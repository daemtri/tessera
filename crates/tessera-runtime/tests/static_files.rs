use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use tessera_runtime::{RuntimeRequest, StaticFiles, StaticMount};

fn req(method: Method, uri: &str, extra: &[(&str, &str)]) -> RuntimeRequest {
    let mut headers = HeaderMap::new();
    for (k, v) in extra {
        headers.insert(
            http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    RuntimeRequest {
        method,
        uri: uri.parse::<Uri>().unwrap(),
        host: "x.example.com".into(),
        headers,
        body: Bytes::new(),
    }
}

#[test]
fn serves_files_clean_url_etag_and_head() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public/dir")).unwrap();
    std::fs::write(site.join("public/hello.txt"), "hi").unwrap();
    std::fs::write(site.join("public/dir/index.html"), "<h1>dir</h1>").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();
    let r = files
        .serve(&req(Method::GET, "/static/hello.txt", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, Bytes::from_static(b"hi"));
    assert!(r.headers.contains_key("etag"));
    let etag = r.headers.get("etag").unwrap().to_str().unwrap().to_string();
    let r304 = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[("if-none-match", &etag)],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(r304.status, StatusCode::NOT_MODIFIED);
    assert!(r304.body.is_empty());
    let head = files
        .serve(&req(Method::HEAD, "/static/hello.txt", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    let clean = files
        .serve(&req(Method::GET, "/static/dir", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(clean.body, Bytes::from_static(b"<h1>dir</h1>"));
    assert_eq!(
        files
            .serve(&req(Method::POST, "/static/hello.txt", &[]))
            .unwrap()
            .unwrap()
            .status,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert!(
        files
            .serve(&req(Method::GET, "/static/%2e%2e/site.toml", &[]))
            .unwrap()
            .is_none()
    );
    assert!(
        files
            .serve(&req(Method::GET, "/static/a%2f..%2fsecret", &[]))
            .unwrap()
            .is_none()
    );
    assert!(
        files
            .serve(&req(Method::GET, "/other", &[]))
            .unwrap()
            .is_none()
    );
}

#[test]
fn headers_cache_control_clean_url_and_mime() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public/about")).unwrap();
    std::fs::create_dir_all(site.join("public/dir")).unwrap();
    std::fs::write(site.join("public/about.html"), "<p>about</p>").unwrap();
    std::fs::write(site.join("public/app.js"), "console.log(1)").unwrap();
    std::fs::write(site.join("public/dir/index.html"), "<h1>dir</h1>").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();

    let html = files
        .serve(&req(Method::GET, "/static/about.html", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(html.headers.get("cache-control").unwrap(), "no-cache");
    assert!(
        html.headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(html.headers.contains_key("last-modified"));
    assert_eq!(
        html.headers
            .get("content-length")
            .unwrap()
            .to_str()
            .unwrap(),
        "12"
    );

    let clean = files
        .serve(&req(Method::GET, "/static/about", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(clean.body, Bytes::from_static(b"<p>about</p>"));

    let js = files
        .serve(&req(Method::GET, "/static/app.js", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(
        js.headers.get("cache-control").unwrap(),
        "public, max-age=3600"
    );

    let root = files.serve(&req(Method::GET, "/static", &[])).unwrap();
    assert!(root.is_none(), "no index.html at mount root");

    let post = files
        .serve(&req(Method::POST, "/static/missing", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(post.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post.headers.get("allow").unwrap(), "GET, HEAD");
}

#[test]
fn traversal_encodings_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/ok.txt"), "ok").unwrap();
    std::fs::write(site.join("secret.txt"), "secret").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();

    for uri in [
        "/static/../secret.txt",
        "/static/%2e%2e/secret.txt",
        "/static/a%2f..%2fsecret.txt",
        "/static/..%5csecret.txt",
        "/static/%00ok.txt",
        "/static/%ff",
    ] {
        assert!(
            files.serve(&req(Method::GET, uri, &[])).unwrap().is_none(),
            "expected rejection for {uri}"
        );
    }
}

#[test]
fn prefix_boundary_and_longest_match() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::create_dir_all(site.join("assets")).unwrap();
    std::fs::create_dir_all(site.join("special")).unwrap();
    std::fs::write(site.join("public/a.txt"), "public").unwrap();
    std::fs::write(site.join("assets/a.txt"), "assets").unwrap();
    std::fs::write(site.join("special/a.txt"), "special").unwrap();
    std::fs::write(site.join("public/assetsfoo"), "public").unwrap();
    let files = StaticFiles::new(
        site,
        &[
            StaticMount {
                prefix: "/".into(),
                dir: "public".into(),
            },
            StaticMount {
                prefix: "/assets".into(),
                dir: "assets".into(),
            },
            StaticMount {
                prefix: "/assets/deep".into(),
                dir: "special".into(),
            },
        ],
    )
    .unwrap();

    let r = files
        .serve(&req(Method::GET, "/assets/deep/a.txt", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(r.body, Bytes::from_static(b"special"));
    let r = files
        .serve(&req(Method::GET, "/assets/a.txt", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(r.body, Bytes::from_static(b"assets"));
    // "/assetsfoo" must not match the "/assets" mount.
    let r = files
        .serve(&req(Method::GET, "/assetsfoo", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(r.body, Bytes::from_static(b"public"));
}

#[test]
fn invalid_mounts_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("outside.txt"), "x").unwrap();

    let bad = [
        StaticMount {
            prefix: "static".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/api".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/api/static".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static?x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static#x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static/../x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static//x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static\\x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static\0x".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static".into(),
            dir: "../outside".into(),
        },
        StaticMount {
            prefix: "/static".into(),
            dir: "missing".into(),
        },
        StaticMount {
            prefix: "/static".into(),
            dir: "outside.txt".into(),
        },
    ];
    for mount in bad {
        assert!(
            StaticFiles::new(site, std::slice::from_ref(&mount)).is_err(),
            "expected invalid mount for {mount:?}"
        );
    }

    let duplicate = [
        StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        },
        StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        },
    ];
    assert!(StaticFiles::new(site, &duplicate).is_err());
}

#[test]
fn symlink_escaping_site_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::fs::write(outside.join("evil.html"), "evil").unwrap();

    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(
        outside.join("secret.txt"),
        site.join("public/link.txt"),
    )
    .and_then(|_| std::os::windows::fs::symlink_dir(&outside, site.join("public/linkdir")));
    #[cfg(not(windows))]
    let created =
        std::os::unix::fs::symlink(outside.join("secret.txt"), site.join("public/link.txt"))
            .and_then(|_| std::os::unix::fs::symlink(&outside, site.join("public/linkdir")));
    if created.is_err() {
        return; // Symlink creation requires privileges on some platforms.
    }

    let files = StaticFiles::new(
        site.as_path(),
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();
    for uri in [
        "/static/link.txt",
        "/static/linkdir/secret.txt",
        "/static/linkdir/evil",
    ] {
        let result = files.serve(&req(Method::GET, uri, &[])).unwrap();
        assert!(
            result.is_none(),
            "symlink escape must not serve {uri}: {result:?}"
        );
    }
}
