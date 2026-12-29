#![allow(dead_code)]

use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use std::collections::BTreeMap;
use std::time::Duration;
use tessera_js::{JsConfig, JsDatabaseConfig};
use tessera_runtime::RuntimeRequest;

pub fn cfg(dir: &std::path::Path, timeout_ms: u64) -> JsConfig {
    JsConfig {
        site_id: "demo".into(),
        site_dir: dir.to_path_buf(),
        base_url: "https://demo.example.com".into(),
        asset_version: "v1".into(),
        settings: serde_json::json!({"k":"v"}).as_object().unwrap().clone(),
        runtime_timeout: Duration::from_millis(timeout_ms),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
        databases: BTreeMap::new(),
        sites: None,
    }
}

#[allow(dead_code)]
pub fn cfg_with_db(dir: &std::path::Path, timeout_ms: u64, driver: &str, dsn: &str) -> JsConfig {
    let mut config = cfg(dir, timeout_ms);
    config.databases.insert(
        "main".into(),
        JsDatabaseConfig {
            name: "main".into(),
            driver: driver.into(),
            dsn: dsn.into(),
            read_dsns: Vec::new(),
            default: true,
            max_open_conns: 10,
            max_idle_conns: 5,
            conn_max_lifetime: Duration::from_secs(30 * 60),
            conn_max_idle_time: Duration::from_secs(5 * 60),
        },
    );
    config
}

pub fn get(rt: &dyn tessera_runtime::SiteRuntime, uri: &str) -> RuntimeRequest {
    let _ = rt;
    RuntimeRequest {
        method: Method::GET,
        uri: uri.parse::<Uri>().unwrap(),
        host: "demo.example.com".into(),
        headers: HeaderMap::new(),
        body: Bytes::new(),
    }
}

#[allow(dead_code)]
pub fn rt(method: Method, uri: &str, body: &str) -> RuntimeRequest {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    RuntimeRequest {
        method,
        uri: uri.parse::<Uri>().unwrap(),
        host: "demo.example.com".into(),
        headers,
        body: Bytes::from(body.to_string()),
    }
}

pub const RSA_PRIVATE_PKCS8_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDRIU/3jj1ZgkY0
JXgYQu5QznSl6z2cQjcigfvsquGj5fpBIO8C6qYZy7L3pEgm5o60fcupwQnuhe4f
Kf5sUgW5sPUYrL5BnLcGl4+6QDIVqE+jb/VFVxdnQiEY9XBzHQjELZbOVzY+Ujdn
IQuLFIFLOC0csPKtVR6k1MBxLZ84vRatA7TPln5FzeHH9Kyc3OFhzDPEm3ffwsmj
mLw81YH6o3fhbL9VsVvvSZWBX/A7jYmF0R5eG1a7Pcg/eL9Fib78p41eYu2jaoeY
/9irgCozrsvJm3HCzrKW0kK7PBc1nxiYvb16x4Hl2r3+l2wbeM4Lzpqi+PnW3bBC
8G/6BN5pAgMBAAECggEAJU5nAIdcRFpsAaNpgBJ4huu9fVewnu5k/X/om/iD1gQR
l4qzeHa5eMKQw4KH6ICalnIWYcrw5Z74spCANXyQTubVYjh2nCfDsqZY2mXXSWvE
ASjYvSzjHOV8GAK4s6BLTwu+6kI+h/GMtpX7hCz9P5je205pjCgyFj9psQbtb2Zh
LXtC97wO0WAuEY2T0V6bQF/lgoPPozV7U50u+TQCVsUAJBh34kkjlQpuTUkd5c/k
9Zd9khEW6f2jR7xdoA2MyXmL487SR2ha0cYRUHA2EskRU+vuS8m87dDr85kZlN1f
ktYDTLC7VD94Ts5pYWHbpHBV9FxVb+Cl1fvkiLRJAQKBgQDZXbJt4tSCSvTFel5e
UzeKvZQ5Y9Aj2QNYRDdWKO1WoUSDF05MPzq3Jho3gtBAvpPmVXk1ome/7mcrh8En
h2tr5Wy/A8nSpLUNUV2ZNV0sS4hrN+IDRfnNgXrrXegHmBZi9J/6wYHpnXv2HCmj
7tvHjXzbXxaq1CX66iCREMk7YQKBgQD2TOCVlGFRacd+2KRbDg3n4swuQ/LZbG+M
2fi9PfMr95IWjYm5bUkI5VgyqoK9gQI/gJCY7Xs0SG+UeeMjambUZKEDnzrsevYo
LziMWnJ3p79IZR02WXHs/3210VEOoXn8KtY4NWgETU0vaIiJRKa5q+6AHs5G8qSq
AyJeNU7ICQKBgQCiy+YjHswCeZkxfiDHjJQAuVQWV4dAEfzLUuwO/8AiLc5eUEo4
GPMk0Mi54qOOmi2zSTjqzqPdv/RNSfOEY4w01zPHLFMwDGP9gX8UjD8oOboGc2g3
A2XAYMVrGn35khLSMlzPNbbS/Twma5lUSkUZBAMLWgBkGVgIwOl7PJM6gQKBgANT
dHDwqQPFbuk6mbWVEgEAogs55ayj9zmqs94yWPdOB44AaUy0uhjBqBg/Dzbp6BLd
dJZsFo7VL5SMtNGEnVDe7wGyg8QvwOU4BgZ3LjaJcF7U5rkWKiCuLo9m/TY6XgBW
v7/QkNAGDzXFrppT8ABv3u+h+t0gZ7LYCf3FsIOpAoGAXymxrjPccGus2TMzNYMp
8bQ19J2GrXhGpJzuo+KVeV9r8FN/O9c0a+ltUpxioJPzxmA9d6ty2nsDH+BFSfwH
yhfT5PbLqfh97pueUENTIFD5cXbV9nFBMqKFVZ6kSZHOj9od4ViVDLFrWtQgNhXP
4cmTZHJpKtQtj5yP4ObV06c=
-----END PRIVATE KEY-----
"#;

pub const RSA_PRIVATE_PKCS1_PEM: &str = r#"-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEA0SFP9449WYJGNCV4GELuUM50pes9nEI3IoH77Krho+X6QSDv
AuqmGcuy96RIJuaOtH3LqcEJ7oXuHyn+bFIFubD1GKy+QZy3BpePukAyFahPo2/1
RVcXZ0IhGPVwcx0IxC2Wzlc2PlI3ZyELixSBSzgtHLDyrVUepNTAcS2fOL0WrQO0
z5Z+Rc3hx/SsnNzhYcwzxJt338LJo5i8PNWB+qN34Wy/VbFb70mVgV/wO42JhdEe
XhtWuz3IP3i/RYm+/KeNXmLto2qHmP/Yq4AqM67LyZtxws6yltJCuzwXNZ8YmL29
eseB5dq9/pdsG3jOC86aovj51t2wQvBv+gTeaQIDAQABAoIBACVOZwCHXERabAGj
aYASeIbrvX1XsJ7uZP1/6Jv4g9YEEZeKs3h2uXjCkMOCh+iAmpZyFmHK8OWe+LKQ
gDV8kE7m1WI4dpwnw7KmWNpl10lrxAEo2L0s4xzlfBgCuLOgS08LvupCPofxjLaV
+4Qs/T+Y3ttOaYwoMhY/abEG7W9mYS17Qve8DtFgLhGNk9Fem0Bf5YKDz6M1e1Od
Lvk0AlbFACQYd+JJI5UKbk1JHeXP5PWXfZIRFun9o0e8XaANjMl5i+PO0kdoWtHG
EVBwNhLJEVPr7kvJvO3Q6/OZGZTdX5LWA0ywu1Q/eE7OaWFh26RwVfRcVW/gpdX7
5Ii0SQECgYEA2V2ybeLUgkr0xXpeXlM3ir2UOWPQI9kDWEQ3VijtVqFEgxdOTD86
tyYaN4LQQL6T5lV5NaJnv+5nK4fBJ4dra+VsvwPJ0qS1DVFdmTVdLEuIazfiA0X5
zYF6613oB5gWYvSf+sGB6Z179hwpo+7bx418218WqtQl+uogkRDJO2ECgYEA9kzg
lZRhUWnHftikWw4N5+LMLkPy2WxvjNn4vT3zK/eSFo2JuW1JCOVYMqqCvYECP4CQ
mO17NEhvlHnjI2pm1GShA5867Hr2KC84jFpyd6e/SGUdNllx7P99tdFRDqF5/CrW
ODVoBE1NL2iIiUSmuavugB7ORvKkqgMiXjVOyAkCgYEAosvmIx7MAnmZMX4gx4yU
ALlUFleHQBH8y1LsDv/AIi3OXlBKOBjzJNDIueKjjpots0k46s6j3b/0TUnzhGOM
NNczxyxTMAxj/YF/FIw/KDm6BnNoNwNlwGDFaxp9+ZIS0jJczzW20v08JmuZVEpF
GQQDC1oAZBlYCMDpezyTOoECgYADU3Rw8KkDxW7pOpm1lRIBAKILOeWso/c5qrPe
Mlj3TgeOAGlMtLoYwagYPw826egS3XSWbBaO1S+UjLTRhJ1Q3u8BsoPEL8DlOAYG
dy42iXBe1Oa5Fiogri6PZv02Ol4AVr+/0JDQBg81xa6aU/AAb97vofrdIGey2An9
xbCDqQKBgF8psa4z3HBrrNkzMzWDKfG0NfSdhq14RqSc7qPilXlfa/BTfzvXNGvp
bVKcYqCT88ZgPXerctp7Ax/gRUn8B8oX0+T2y6n4fe6bnlBDUyBQ+XF21fZxQTKi
hVWepEmRzo/aHeFYlQyxa1rUIDYVz+HJk2RyaSrULY+cj+Dm1dOn
-----END RSA PRIVATE KEY-----
"#;

pub const RSA_PUBLIC_PKIX_PEM: &str = r#"-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA0SFP9449WYJGNCV4GELu
UM50pes9nEI3IoH77Krho+X6QSDvAuqmGcuy96RIJuaOtH3LqcEJ7oXuHyn+bFIF
ubD1GKy+QZy3BpePukAyFahPo2/1RVcXZ0IhGPVwcx0IxC2Wzlc2PlI3ZyELixSB
SzgtHLDyrVUepNTAcS2fOL0WrQO0z5Z+Rc3hx/SsnNzhYcwzxJt338LJo5i8PNWB
+qN34Wy/VbFb70mVgV/wO42JhdEeXhtWuz3IP3i/RYm+/KeNXmLto2qHmP/Yq4Aq
M67LyZtxws6yltJCuzwXNZ8YmL29eseB5dq9/pdsG3jOC86aovj51t2wQvBv+gTe
aQIDAQAB
-----END PUBLIC KEY-----
"#;

pub const RSA_PUBLIC_PKCS1_PEM: &str = r#"-----BEGIN RSA PUBLIC KEY-----
MIIBCgKCAQEA0SFP9449WYJGNCV4GELuUM50pes9nEI3IoH77Krho+X6QSDvAuqm
Gcuy96RIJuaOtH3LqcEJ7oXuHyn+bFIFubD1GKy+QZy3BpePukAyFahPo2/1RVcX
Z0IhGPVwcx0IxC2Wzlc2PlI3ZyELixSBSzgtHLDyrVUepNTAcS2fOL0WrQO0z5Z+
Rc3hx/SsnNzhYcwzxJt338LJo5i8PNWB+qN34Wy/VbFb70mVgV/wO42JhdEeXhtW
uz3IP3i/RYm+/KeNXmLto2qHmP/Yq4AqM67LyZtxws6yltJCuzwXNZ8YmL29eseB
5dq9/pdsG3jOC86aovj51t2wQvBv+gTeaQIDAQAB
-----END RSA PUBLIC KEY-----
"#;

pub const RSA_CERT_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIIBpTCCAY2gAwIBAgIBATALBgkqhkiG9w0BAQswFzEVMBMGA1UEAwwMVGVzc2Vy
YSBUZXN0MB4XDTI0MDEwMTAwMDAwMFoXDTM0MDEwMTAwMDAwMFowFzEVMBMGA1UE
AwwMVGVzc2VyYSBUZXN0MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA
0SFP9449WYJGNCV4GELuUM50pes9nEI3IoH77Krho+X6QSDvAuqmGcuy96RIJuaO
tH3LqcEJ7oXuHyn+bFIFubD1GKy+QZy3BpePukAyFahPo2/1RVcXZ0IhGPVwcx0I
xC2Wzlc2PlI3ZyELixSBSzgtHLDyrVUepNTAcS2fOL0WrQO0z5Z+Rc3hx/SsnNzh
YcwzxJt338LJo5i8PNWB+qN34Wy/VbFb70mVgV/wO42JhdEeXhtWuz3IP3i/RYm+
/KeNXmLto2qHmP/Yq4AqM67LyZtxws6yltJCuzwXNZ8YmL29eseB5dq9/pdsG3jO
C86aovj51t2wQvBv+gTeaQIDAQABMAsGCSqGSIb3DQEBCwMFAAECAwQ=
-----END CERTIFICATE-----
"#;

pub const EC_P256_PRIVATE_PKCS8_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg/me3iK3vf8tUE/Nq
ClbVpxeBCcHqYF8UE37XFzGT4TmhRANCAAQTxhJ/zImlwhdubeTmpErW5VHjQkbf
YnNXg5ALEax02GiCX4RLoKpdbXMcyekFrKyc1WF86uoMm1afvcjXaZJ5
-----END PRIVATE KEY-----
"#;

pub const EC_P256_PRIVATE_SEC1_PEM: &str = r#"-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIP5nt4it73/LVBPzagpW1acXgQnB6mBfFBN+1xcxk+E5oAoGCCqGSM49
AwEHoUQDQgAEE8YSf8yJpcIXbm3k5qRK1uVR40JG32JzV4OQCxGsdNhogl+ES6Cq
XW1zHMnpBaysnNVhfOrqDJtWn73I12mSeQ==
-----END EC PRIVATE KEY-----
"#;

pub const EC_P256_PUBLIC_PKIX_PEM: &str = r#"-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEE8YSf8yJpcIXbm3k5qRK1uVR40JG
32JzV4OQCxGsdNhogl+ES6CqXW1zHMnpBaysnNVhfOrqDJtWn73I12mSeQ==
-----END PUBLIC KEY-----
"#;

pub const EC_P256_CERT_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIHXMIHBoAMCAQICAQEwCgYIKoZIzj0EAwIwFzEVMBMGA1UEAwwMVGVzc2VyYSBU
ZXN0MB4XDTI0MDEwMTAwMDAwMFoXDTM0MDEwMTAwMDAwMFowFzEVMBMGA1UEAwwM
VGVzc2VyYSBUZXN0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEE8YSf8yJpcIX
bm3k5qRK1uVR40JG32JzV4OQCxGsdNhogl+ES6CqXW1zHMnpBaysnNVhfOrqDJtW
n73I12mSeTAKBggqhkjOPQQDAgMFAAECAwQ=
-----END CERTIFICATE-----
"#;

pub const EC_P256_ALT_PRIVATE_PKCS8_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgUFVv+5YtTWOFkIiY
0Iu5FmJ2/M3kO2/W5pqWUyDQFpmhRANCAASdlIJ/8zRIMIrv7RtCvOI/c+WAPerj
k853z/F0e1yq5Y3sbM9Fy7sIPW3wkDRVxdIgVIfaVUpY4PTg3oN8DEFM
-----END PRIVATE KEY-----
"#;

pub const EC_P256_ALT_PUBLIC_PKIX_PEM: &str = r#"-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEnZSCf/M0SDCK7+0bQrziP3PlgD3q
45POd8/xdHtcquWN7GzPRcu7CD1t8JA0VcXSIFSH2lVKWOD04N6DfAxBTA==
-----END PUBLIC KEY-----
"#;

pub const EC_P384_PRIVATE_PKCS8_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDABLAZGTk5HF4CUbcso
9ZEDxtJaV5KgZoLcDpfrQF08CZj3IsTuiWPId8SoqUhfRLahZANiAAS79uNGJkCg
jRkQlp2L3hmhWFjRHR9dMLgWLHcpfh/BBewD9vBTTE5PPQkG+U4GfGHsK82ScNcP
CkPXx5xR0Owsjm320zXdmcYV27RBuO7IVDAQMcJHxd63C1tRHJbg9xc=
-----END PRIVATE KEY-----
"#;

pub const EC_P384_PRIVATE_SEC1_PEM: &str = r#"-----BEGIN EC PRIVATE KEY-----
MIGkAgEBBDABLAZGTk5HF4CUbcso9ZEDxtJaV5KgZoLcDpfrQF08CZj3IsTuiWPI
d8SoqUhfRLagBwYFK4EEACKhZANiAAS79uNGJkCgjRkQlp2L3hmhWFjRHR9dMLgW
LHcpfh/BBewD9vBTTE5PPQkG+U4GfGHsK82ScNcPCkPXx5xR0Owsjm320zXdmcYV
27RBuO7IVDAQMcJHxd63C1tRHJbg9xc=
-----END EC PRIVATE KEY-----
"#;

pub const EC_P384_PUBLIC_PKIX_PEM: &str = r#"-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEu/bjRiZAoI0ZEJadi94ZoVhY0R0fXTC4
Fix3KX4fwQXsA/bwU0xOTz0JBvlOBnxh7CvNknDXDwpD18ecUdDsLI5t9tM13ZnG
Fdu0QbjuyFQwEDHCR8XetwtbURyW4PcX
-----END PUBLIC KEY-----
"#;

pub const EC_P384_CERT_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIH0MIHeoAMCAQICAQEwCgYIKoZIzj0EAwMwFzEVMBMGA1UEAwwMVGVzc2VyYSBU
ZXN0MB4XDTI0MDEwMTAwMDAwMFoXDTM0MDEwMTAwMDAwMFowFzEVMBMGA1UEAwwM
VGVzc2VyYSBUZXN0MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEu/bjRiZAoI0ZEJad
i94ZoVhY0R0fXTC4Fix3KX4fwQXsA/bwU0xOTz0JBvlOBnxh7CvNknDXDwpD18ec
UdDsLI5t9tM13ZnGFdu0QbjuyFQwEDHCR8XetwtbURyW4PcXMAoGCCqGSM49BAMD
AwUAAQIDBA==
-----END CERTIFICATE-----
"#;

pub const EC_P521_PRIVATE_PKCS8_PEM: &str = r#"-----BEGIN PRIVATE KEY-----
MIHuAgEAMBAGByqGSM49AgEGBSuBBAAjBIHWMIHTAgEBBEIBZknUfAx0GK4z/SLq
fjwL0rcjOnGDATyQkd/Dz1Es+5mXbcO7cGCp1oSrSjQZv2bIV6ZMcVZFIsXhs5tb
D4SwjEChgYkDgYYABAB/kOYtZr6u3b4c2algwEAOgZnXVkG2CmKi9nkIkhVd0wA9
jVLjrUAZxuLPgZ6amdVXRtAjbk0bKq/FrTFRgoIZBgHqbWY232l1vfUEEsVP9zOD
jTqB3CLnBDbh4DrkUEZiP483wti2trJTnSXmit6DyWXMlMEd21ALrmACCXrje3TW
0Q==
-----END PRIVATE KEY-----
"#;

pub const EC_P521_PRIVATE_SEC1_PEM: &str = r#"-----BEGIN EC PRIVATE KEY-----
MIHcAgEBBEIBZknUfAx0GK4z/SLqfjwL0rcjOnGDATyQkd/Dz1Es+5mXbcO7cGCp
1oSrSjQZv2bIV6ZMcVZFIsXhs5tbD4SwjECgBwYFK4EEACOhgYkDgYYABAB/kOYt
Zr6u3b4c2algwEAOgZnXVkG2CmKi9nkIkhVd0wA9jVLjrUAZxuLPgZ6amdVXRtAj
bk0bKq/FrTFRgoIZBgHqbWY232l1vfUEEsVP9zODjTqB3CLnBDbh4DrkUEZiP483
wti2trJTnSXmit6DyWXMlMEd21ALrmACCXrje3TW0Q==
-----END EC PRIVATE KEY-----
"#;

pub const EC_P521_PUBLIC_PKIX_PEM: &str = r#"-----BEGIN PUBLIC KEY-----
MIGbMBAGByqGSM49AgEGBSuBBAAjA4GGAAQAf5DmLWa+rt2+HNmpYMBADoGZ11ZB
tgpiovZ5CJIVXdMAPY1S461AGcbiz4GempnVV0bQI25NGyqvxa0xUYKCGQYB6m1m
Nt9pdb31BBLFT/czg406gdwi5wQ24eA65FBGYj+PN8LYtrayU50l5oreg8llzJTB
HdtQC65gAgl643t01tE=
-----END PUBLIC KEY-----
"#;

pub const EC_P521_CERT_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIIBGzCCAQSgAwIBAgIBATAKBggqhkjOPQQDBDAXMRUwEwYDVQQDDAxUZXNzZXJh
IFRlc3QwHhcNMjQwMTAxMDAwMDAwWhcNMzQwMTAxMDAwMDAwWjAXMRUwEwYDVQQD
DAxUZXNzZXJhIFRlc3QwgZswEAYHKoZIzj0CAQYFK4EEACMDgYYABAB/kOYtZr6u
3b4c2algwEAOgZnXVkG2CmKi9nkIkhVd0wA9jVLjrUAZxuLPgZ6amdVXRtAjbk0b
Kq/FrTFRgoIZBgHqbWY232l1vfUEEsVP9zODjTqB3CLnBDbh4DrkUEZiP483wti2
trJTnSXmit6DyWXMlMEd21ALrmACCXrje3TW0TAKBggqhkjOPQQDBAMFAAECAwQ=
-----END CERTIFICATE-----
"#;

/// Static PEM key pair used by JWT/crypto integration tests.
#[derive(Clone, Debug)]
pub struct TestKeyPair {
    pub private_pem: String,
    pub public_pem: String,
}

pub fn rsa_keypair() -> TestKeyPair {
    TestKeyPair {
        private_pem: RSA_PRIVATE_PKCS8_PEM.to_string(),
        public_pem: RSA_PUBLIC_PKIX_PEM.to_string(),
    }
}

pub fn rsa_pkcs1_private_pem() -> String {
    RSA_PRIVATE_PKCS1_PEM.to_string()
}

pub fn rsa_pkcs1_public_pem() -> String {
    RSA_PUBLIC_PKCS1_PEM.to_string()
}

pub fn rsa_cert_pem() -> String {
    RSA_CERT_PEM.to_string()
}

pub fn ec_keypair(algorithm: &str) -> TestKeyPair {
    let (private_pem, public_pem) = match algorithm {
        "ES256" => (EC_P256_PRIVATE_PKCS8_PEM, EC_P256_PUBLIC_PKIX_PEM),
        "ES384" => (EC_P384_PRIVATE_PKCS8_PEM, EC_P384_PUBLIC_PKIX_PEM),
        "ES512" => (EC_P521_PRIVATE_PKCS8_PEM, EC_P521_PUBLIC_PKIX_PEM),
        other => panic!("unsupported EC test algorithm: {other}"),
    };
    TestKeyPair {
        private_pem: private_pem.to_string(),
        public_pem: public_pem.to_string(),
    }
}

pub fn ec_sec1_private_pem(algorithm: &str) -> String {
    match algorithm {
        "ES256" => EC_P256_PRIVATE_SEC1_PEM,
        "ES384" => EC_P384_PRIVATE_SEC1_PEM,
        "ES512" => EC_P521_PRIVATE_SEC1_PEM,
        other => panic!("unsupported EC test algorithm: {other}"),
    }
    .to_string()
}

pub fn ec_cert_pem(algorithm: &str) -> String {
    match algorithm {
        "ES256" => EC_P256_CERT_PEM,
        "ES384" => EC_P384_CERT_PEM,
        "ES512" => EC_P521_CERT_PEM,
        other => panic!("unsupported EC test algorithm: {other}"),
    }
    .to_string()
}

pub fn ec_alt_p256_keypair() -> TestKeyPair {
    TestKeyPair {
        private_pem: EC_P256_ALT_PRIVATE_PKCS8_PEM.to_string(),
        public_pem: EC_P256_ALT_PUBLIC_PKIX_PEM.to_string(),
    }
}
