use std::path::Path;

use serde_json::json;
use tessera_template::{RenderBase, TemplateError, TemplateSet};

fn base() -> RenderBase {
    RenderBase {
        base_url: "https://example.com/".into(),
        asset_version: "abcdef0123456789".into(),
        current_path: "/about".into(),
        year: 2026,
    }
}

fn write_template(dir: &Path, name: &str, source: &str) {
    std::fs::create_dir_all(dir.join("templates")).unwrap();
    std::fs::write(dir.join("templates").join(name), source).unwrap();
}

#[test]
fn render_merges_base_vars_and_escapes_html() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    std::fs::write(
        dir.path().join("templates/home.html"),
        "{{ base_url }}|{{ asset_version }}|{{ current_path }}|{{ canonical }}|{{ year }}|{{ title }}|{{ html }}",
    )
    .unwrap();
    let set = tessera_template::TemplateSet::load(dir.path()).unwrap();
    let base = tessera_template::RenderBase {
        base_url: "https://example.com/".into(),
        asset_version: "abcdef0123456789".into(),
        current_path: "/about".into(),
        year: 2026,
    };
    assert_eq!(base.canonical(), "https://example.com/about");
    let out = set
        .render(
            "home.html",
            &serde_json::json!({
                "title": "T", "html": "<b>x</b>", "year": 1999
            }),
            &base,
        )
        .unwrap();
    assert_eq!(
        out,
        "https://example.com/|abcdef0123456789|/about|https://example.com/about|1999|T|&lt;b&gt;x&lt;/b&gt;"
    );
}

#[test]
fn rejects_bad_names_and_missing_templates() {
    let dir = tempfile::tempdir().unwrap();
    let set = tessera_template::TemplateSet::load(dir.path()).unwrap();
    let base = tessera_template::RenderBase {
        base_url: "https://example.com".into(),
        asset_version: String::new(),
        current_path: "/".into(),
        year: 2026,
    };
    assert!(
        set.render("../x.html", &serde_json::json!({}), &base)
            .is_err()
    );
    assert!(
        set.render("missing.html", &serde_json::json!({}), &base)
            .is_err()
    );
}

#[test]
fn canonical_trims_trailing_slashes() {
    let base = RenderBase {
        base_url: "https://example.com///".into(),
        asset_version: String::new(),
        current_path: "/about".into(),
        year: 2026,
    };
    assert_eq!(base.canonical(), "https://example.com/about");
}

#[test]
fn data_overrides_base_vars_and_safe_filter_is_available() {
    let dir = tempfile::tempdir().unwrap();
    write_template(
        dir.path(),
        "page.html",
        "{{ base_url }}|{{ html }}|{{ html | safe }}",
    );
    let set = TemplateSet::load(dir.path()).unwrap();
    let out = set
        .render(
            "page.html",
            &json!({"base_url": "https://override.test", "html": "<i>ok</i>"}),
            &base(),
        )
        .unwrap();
    assert_eq!(out, "https://override.test|&lt;i&gt;ok&lt;/i&gt;|<i>ok</i>");
}

#[test]
fn bad_template_names_are_invalid_name_errors() {
    let dir = tempfile::tempdir().unwrap();
    let set = TemplateSet::load(dir.path()).unwrap();
    for name in [
        "../x.html",
        "sub/x.html",
        "sub\\x.html",
        "x.html\0",
        "x.txt",
        "..",
        "",
        "/abs.html",
    ] {
        let err = set.render(name, &json!({}), &base()).unwrap_err();
        assert!(
            matches!(err, TemplateError::InvalidName(_)),
            "expected InvalidName for {name:?}, got {err:?}"
        );
    }
}

#[test]
fn missing_template_is_not_found_error() {
    let dir = tempfile::tempdir().unwrap();
    let set = TemplateSet::load(dir.path()).unwrap();
    let err = set.render("missing.html", &json!({}), &base()).unwrap_err();
    assert!(matches!(err, TemplateError::NotFound(name) if name == "missing.html"));
}

#[test]
fn load_validates_syntax_and_returns_parse_error() {
    let dir = tempfile::tempdir().unwrap();
    write_template(dir.path(), "broken.html", "{% if x %}oops");
    let err = TemplateSet::load(dir.path()).err().unwrap();
    assert!(matches!(err, TemplateError::Parse(_)), "got {err:?}");
}

#[test]
fn missing_or_empty_template_dir_yields_empty_set() {
    let dir = tempfile::tempdir().unwrap();
    let set = TemplateSet::load(dir.path()).unwrap();
    assert!(matches!(
        set.render("home.html", &json!({}), &base()).unwrap_err(),
        TemplateError::NotFound(_)
    ));
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    let set = TemplateSet::load(dir.path()).unwrap();
    assert!(matches!(
        set.render("home.html", &json!({}), &base()).unwrap_err(),
        TemplateError::NotFound(_)
    ));
}

#[test]
fn load_only_reads_top_level_html_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    write_template(dir.path(), "ok.html", "ok");
    write_template(dir.path(), "notes.txt", "ignored");
    std::fs::create_dir(dir.path().join("templates/nested")).unwrap();
    std::fs::write(dir.path().join("templates/nested/deep.html"), "deep").unwrap();
    let set = TemplateSet::load(dir.path()).unwrap();
    assert_eq!(set.render("ok.html", &json!({}), &base()).unwrap(), "ok");
    assert!(matches!(
        set.render("deep.html", &json!({}), &base()).unwrap_err(),
        TemplateError::NotFound(_)
    ));
    assert!(matches!(
        set.render("notes.txt", &json!({}), &base()).unwrap_err(),
        TemplateError::InvalidName(_)
    ));
}

#[test]
fn runtime_render_failure_is_render_error() {
    let dir = tempfile::tempdir().unwrap();
    write_template(dir.path(), "boom.html", "{{ 1 + \"x\" }}");
    let set = TemplateSet::load(dir.path()).unwrap();
    let err = set.render("boom.html", &json!({}), &base()).unwrap_err();
    assert!(matches!(err, TemplateError::Render(_)), "got {err:?}");
}
