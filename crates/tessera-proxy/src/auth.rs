//! HTTP Basic Auth request parsing and verification.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, header};

use crate::config::BasicAuthConfig;

pub(crate) fn is_authorized(config: &BasicAuthConfig, headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return false;
    };
    let Ok(raw) = value.to_str() else {
        return false;
    };
    let mut parts = raw.split_whitespace();
    let Some(scheme) = parts.next() else {
        return false;
    };
    let Some(token) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || !scheme.eq_ignore_ascii_case("basic") {
        return false;
    }
    let Ok(decoded) = STANDARD.decode(token) else {
        return false;
    };
    let Ok(credentials) = std::str::from_utf8(&decoded) else {
        return false;
    };
    let Some((username, password)) = credentials.split_once(':') else {
        return false;
    };
    if username.is_empty()
        || password.is_empty()
        || username.contains('\0')
        || password.contains('\0')
    {
        return false;
    }
    config.verify(username, password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use http::{HeaderMap, HeaderValue, header};

    fn config(realm: &str) -> crate::config::BasicAuthConfig {
        crate::config::BasicAuthConfig {
            realm: realm.to_string(),
            users: vec![("alice".to_string(), "secret".to_string())],
        }
    }

    fn auth_header(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(value).unwrap(),
        );
        headers
    }

    #[test]
    fn parses_valid_basic_authorizations() {
        let cfg = config("Restricted");
        let encoded = STANDARD.encode("alice:secret");
        assert!(is_authorized(
            &cfg,
            &auth_header(&format!("Basic {encoded}"))
        ));
        assert!(is_authorized(
            &cfg,
            &auth_header(&format!("  bAsIc   {encoded}  "))
        ));
        assert!(!is_authorized(&cfg, &HeaderMap::new()));
        assert!(!is_authorized(&cfg, &auth_header("Bearer token")));
        assert!(!is_authorized(&cfg, &auth_header("Basic !!!")));
        let invalid_utf8 = STANDARD.encode([0xff, b':', b'x']);
        assert!(!is_authorized(
            &cfg,
            &auth_header(&format!("Basic {invalid_utf8}"))
        ));
        for raw in ["nocolon", ":secret", "alice:"] {
            let encoded = STANDARD.encode(raw);
            assert!(
                !is_authorized(&cfg, &auth_header(&format!("Basic {encoded}"))),
                "{raw:?} should be rejected"
            );
        }
        for raw in [
            format!("alice:secret{}", "\0".repeat(256)),
            format!("alice{}:secret", "\0".repeat(256)),
            format!("alice:secret{}", "\0".repeat(512)),
        ] {
            let encoded = STANDARD.encode(&raw);
            assert!(
                !is_authorized(&cfg, &auth_header(&format!("Basic {encoded}"))),
                "NUL-padded credentials should be rejected"
            );
        }
    }

    #[test]
    fn challenge_header_uses_realm() {
        let cfg = config("Admin Area");
        assert_eq!(
            cfg.challenge_header().to_str().unwrap(),
            "Basic realm=\"Admin Area\""
        );
    }
}
