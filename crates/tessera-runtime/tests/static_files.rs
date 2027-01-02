use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use tessera_runtime::{RuntimeRequest, StaticError, StaticFiles, StaticMount};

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
        "/static/%2e%2e/%2e%2e/etc/passwd",
        "/static/a%2f..%2fsecret.txt",
        "/static/..%5csecret.txt",
        "/static/%00ok.txt",
        "/static/%ff",
        "/static/C:/secret.txt",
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
fn root_mount_serves_legacy_404_html_for_get_and_head() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/404.html"), "<h1>missing</h1>").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();

    let get = files
        .serve_404(&req(Method::GET, "/missing", &[]), None)
        .unwrap()
        .unwrap();
    assert_eq!(get.status, StatusCode::NOT_FOUND);
    assert_eq!(
        get.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(get.headers.get("cache-control").unwrap(), "no-cache");
    assert_eq!(get.body, Bytes::from_static(b"<h1>missing</h1>"));

    let head = files
        .serve_404(&req(Method::HEAD, "/missing", &[]), None)
        .unwrap()
        .unwrap();
    assert_eq!(head.status, StatusCode::NOT_FOUND);
    assert_eq!(
        head.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(head.headers.get("cache-control").unwrap(), "no-cache");
    assert!(head.body.is_empty());

    // Only a root mount participates; absent 404.html falls through.
    let non_root = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();
    assert!(
        non_root
            .serve_404(&req(Method::GET, "/missing", &[]), None)
            .unwrap()
            .is_none()
    );
    std::fs::remove_file(site.join("public/404.html")).unwrap();
    assert!(
        files
            .serve_404(&req(Method::GET, "/missing", &[]), None)
            .unwrap()
            .is_none()
    );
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
        StaticMount {
            prefix: "/static".into(),
            dir: "public\\x".into(),
        },
        StaticMount {
            prefix: "/static".into(),
            dir: "C:foo".into(),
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
fn percent_encoded_slash_is_rejected_even_when_target_exists() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public/a")).unwrap();
    std::fs::write(site.join("public/a/b"), "nested").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();

    assert!(
        files
            .serve(&req(Method::GET, "/static/a%2fb", &[]))
            .unwrap()
            .is_none()
    );
    assert!(
        files
            .serve(&req(Method::GET, "/static/a%2Fb", &[]))
            .unwrap()
            .is_none()
    );
    let ok = files
        .serve(&req(Method::GET, "/static/a/b", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(ok.body, Bytes::from_static(b"nested"));
}

#[test]
fn server_files_are_never_served_from_root_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::create_dir_all(site.join("lib")).unwrap();
    std::fs::create_dir_all(site.join("templates")).unwrap();
    std::fs::create_dir_all(site.join("frontend")).unwrap();
    std::fs::write(site.join("site.toml"), "id = \"x\"").unwrap();
    std::fs::write(site.join("index.js"), "module.exports = {}").unwrap();
    std::fs::write(site.join("lib/secret.js"), "secret").unwrap();
    std::fs::write(site.join("templates/page.html"), "secret").unwrap();
    std::fs::write(site.join("frontend/index.js"), "secret").unwrap();
    std::fs::write(site.join("public/ok.txt"), "ok").unwrap();

    for dir in [".", "", "./", "lib", "templates", "frontend"] {
        assert!(
            StaticFiles::new(
                site,
                &[StaticMount {
                    prefix: "/".into(),
                    dir: dir.into(),
                }]
            )
            .is_err(),
            "mount dir {dir:?} must be rejected"
        );
    }

    // A non-root public mount still works, including at the root URL prefix.
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();
    let r = files
        .serve(&req(Method::GET, "/ok.txt", &[]))
        .unwrap()
        .unwrap();
    assert_eq!(r.body, Bytes::from_static(b"ok"));
    assert!(
        files
            .serve(&req(Method::GET, "/site.toml", &[]))
            .unwrap()
            .is_none()
    );
    assert!(
        files
            .serve(&req(Method::GET, "/index.js", &[]))
            .unwrap()
            .is_none()
    );
}

#[test]
fn if_modified_since_returns_304() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/hello.txt"), "hi").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();
    let first = files
        .serve(&req(Method::GET, "/static/hello.txt", &[]))
        .unwrap()
        .unwrap();
    let last_modified = first
        .headers
        .get("last-modified")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let not_modified = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[("if-modified-since", &last_modified)],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(not_modified.status, StatusCode::NOT_MODIFIED);
    assert!(not_modified.body.is_empty());

    let future_date = httpdate::fmt_http_date(
        std::time::SystemTime::now() + std::time::Duration::from_secs(3600),
    );
    let future = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[("if-modified-since", &future_date)],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(future.status, StatusCode::NOT_MODIFIED);

    let old = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[("if-modified-since", "Thu, 01 Jan 1970 00:00:00 GMT")],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(old.status, StatusCode::OK);
    assert_eq!(old.body, Bytes::from_static(b"hi"));

    let invalid = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[("if-modified-since", "not-a-date")],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(invalid.status, StatusCode::OK);

    // If-None-Match takes precedence when both are present.
    let etag = first
        .headers
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let precedence = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[
                ("if-none-match", "\"other\""),
                ("if-modified-since", &last_modified),
            ],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(precedence.status, StatusCode::OK);
    let matched = files
        .serve(&req(
            Method::GET,
            "/static/hello.txt",
            &[
                ("if-none-match", &etag),
                ("if-modified-since", "Thu, 01 Jan 1970 00:00:00 GMT"),
            ],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(matched.status, StatusCode::NOT_MODIFIED);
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

#[test]
fn size_limit_rejects_oversized_files_before_reading_for_get_and_head() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/big.txt"), "0123456789").unwrap();
    let files = StaticFiles::new(
        site,
        &[StaticMount {
            prefix: "/static".into(),
            dir: "public".into(),
        }],
    )
    .unwrap();

    for method in [Method::GET, Method::HEAD] {
        let err = files
            .serve_with_limit(&req(method.clone(), "/static/big.txt", &[]), Some(9))
            .unwrap_err();
        assert!(
            matches!(err, StaticError::TooLarge(10)),
            "{method} got {err:?}"
        );
    }

    let exact = files
        .serve_with_limit(&req(Method::GET, "/static/big.txt", &[]), Some(10))
        .unwrap()
        .unwrap();
    assert_eq!(exact.status, StatusCode::OK);
    assert_eq!(exact.body, Bytes::from_static(b"0123456789"));
    let head = files
        .serve_with_limit(&req(Method::HEAD, "/static/big.txt", &[]), Some(10))
        .unwrap()
        .unwrap();
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(head.headers.get("content-length").unwrap(), "10");
}
