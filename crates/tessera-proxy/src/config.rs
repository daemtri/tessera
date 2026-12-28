//! Proxy configuration parsing and validation.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use http::{HeaderName, HeaderValue, Method, StatusCode};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{Map, Value};
use url::Url;

use crate::tls::TlsRuntime;

const MAX_PROXY_DURATION_MS: i64 = i64::MAX / 1_000_000;
const DEFAULT_MAX_BODY_BYTES: u64 = 10 * 1024 * 1024;

/// A sanitized proxy configuration error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ProxyError {
    message: String,
}

impl ProxyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MatchKind {
    Exact,
    Prefix,
    Regex,
}

#[derive(Debug, Clone)]
pub(crate) struct UpstreamConfig {
    pub(crate) url: Url,
    pub(crate) base_path: String,
    pub(crate) weight: u32,
    pub(crate) backup: bool,
}

impl UpstreamConfig {
    pub(crate) fn authority_host(&self) -> String {
        let host = self.url.host_str().unwrap_or("");
        match self.url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadBalancerKind {
    RoundRobin,
    WeightedRoundRobin,
    LeastConn,
    Random,
}

#[derive(Debug, Clone)]
pub(crate) struct HealthCheckConfig {
    pub(crate) enabled: bool,
    pub(crate) path: String,
    pub(crate) interval: Duration,
    pub(crate) timeout: Duration,
    pub(crate) unhealthy_after: u32,
    pub(crate) healthy_after: u32,
    pub(crate) expected_status: Option<Vec<u16>>,
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: "/".to_string(),
            interval: Duration::from_millis(5000),
            timeout: Duration::from_millis(2000),
            unhealthy_after: 3,
            healthy_after: 2,
            expected_status: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BasicAuthConfig {
    pub(crate) realm: String,
    pub(crate) users: Vec<(String, String)>,
}

impl fmt::Debug for BasicAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasicAuthConfig")
            .field("realm", &self.realm)
            .field("users", &"<redacted>")
            .finish()
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let max = left.len().max(right.len());
    let mut diff = u8::from(left.len() != right.len());
    for index in 0..max {
        let a = *left.get(index).unwrap_or(&0);
        let b = *right.get(index).unwrap_or(&0);
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

impl BasicAuthConfig {
    pub(crate) fn verify(&self, username: &str, password: &str) -> bool {
        let username = username.as_bytes();
        let password = password.as_bytes();
        let mut matched = false;
        for (configured_user, configured_password) in &self.users {
            let user_ok = constant_time_eq(configured_user.as_bytes(), username);
            let password_ok = constant_time_eq(configured_password.as_bytes(), password);
            matched |= user_ok & password_ok;
        }
        matched
    }

    pub(crate) fn challenge_header(&self) -> HeaderValue {
        HeaderValue::from_str(&format!("Basic realm=\"{}\"", self.realm)).unwrap_or_else(|_| {
            HeaderValue::from_static("Basic realm=\"Restricted\"")
        })
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HeaderRules {
    pub(crate) remove: Vec<HeaderName>,
    pub(crate) set: Vec<(HeaderName, Vec<HeaderValue>)>,
    pub(crate) add: Vec<(HeaderName, Vec<HeaderValue>)>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct QueryRules {
    pub(crate) remove: Vec<String>,
    pub(crate) set: Vec<(String, Vec<String>)>,
    pub(crate) add: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone)]
pub(crate) struct RewriteConfig {
    pub(crate) strip_prefix: String,
    pub(crate) path_regex: Option<Regex>,
    pub(crate) replacement: String,
    pub(crate) add_prefix: String,
    pub(crate) query: QueryRules,
}

impl Default for RewriteConfig {
    fn default() -> Self {
        Self {
            strip_prefix: String::new(),
            path_regex: None,
            replacement: String::new(),
            add_prefix: String::new(),
            query: QueryRules::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TimeoutConfig {
    pub(crate) connect: Duration,
    pub(crate) response: Duration,
    pub(crate) idle: Duration,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            connect: Duration::from_millis(5000),
            response: Duration::from_millis(30000),
            idle: Duration::from_millis(60000),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RetryConfig {
    pub(crate) attempts: u8,
    pub(crate) methods: HashSet<Method>,
    pub(crate) statuses: HashSet<StatusCode>,
    pub(crate) backoff: Duration,
}

impl Default for RetryConfig {
    fn default() -> Self {
        let methods = [Method::GET, Method::HEAD, Method::OPTIONS]
            .into_iter()
            .collect();
        let statuses = [
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
        ]
        .into_iter()
        .collect();
        Self {
            attempts: 1,
            methods,
            statuses,
            backoff: Duration::ZERO,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct StreamingConfig {
    pub(crate) flush_interval_ms: i64,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            flush_interval_ms: -1,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ErrorResponseConfig {
    pub(crate) status: StatusCode,
    pub(crate) body: String,
    pub(crate) headers: Vec<(HeaderName, Vec<HeaderValue>)>,
}

impl Default for ErrorResponseConfig {
    fn default() -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            body: "Bad Gateway".to_string(),
            headers: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct ProxyConfig {
    pub(crate) pattern: String,
    pub(crate) match_kind: MatchKind,
    pub(crate) regex: Option<Regex>,
    pub(crate) methods: Option<HashSet<Method>>,
    pub(crate) upstreams: Vec<UpstreamConfig>,
    pub(crate) load_balancer: LoadBalancerKind,
    pub(crate) health_check: HealthCheckConfig,
    pub(crate) rewrite: RewriteConfig,
    pub(crate) preserve_host: bool,
    pub(crate) host: Option<String>,
    pub(crate) request_headers: HeaderRules,
    pub(crate) response_headers: HeaderRules,
    pub(crate) timeouts: TimeoutConfig,
    pub(crate) retry: RetryConfig,
    pub(crate) tls: TlsRuntime,
    pub(crate) websocket: bool,
    pub(crate) streaming: StreamingConfig,
    pub(crate) compression_gzip: bool,
    pub(crate) max_body_bytes: u64,
    pub(crate) error_response: ErrorResponseConfig,
    pub(crate) basic_auth: Option<BasicAuthConfig>,
}

impl ProxyConfig {
    pub(crate) fn parse(pattern: &str, value: Value) -> Result<Self, ProxyError> {
        let pattern = pattern.trim();
        if pattern.is_empty()
            || !pattern.starts_with('/')
            || pattern.contains(['?', '#', '\0'])
        {
            return Err(ProxyError::new(format!(
                "代理 pattern {pattern:?} 无效（必须以 / 开头且不含 ?/#/NUL）"
            )));
        }
        let map = as_object(&value, "app.proxy 配置")?;
        check_keys(
            map,
            &[
                "match",
                "methods",
                "upstreams",
                "loadBalancer",
                "healthCheck",
                "rewrite",
                "preserveHost",
                "host",
                "headers",
                "timeouts",
                "retry",
                "tls",
                "websocket",
                "streaming",
                "compression",
                "maxBodyBytes",
                "errorResponse",
                "basicAuth",
            ],
            "app.proxy 配置",
        )?;

        let match_kind = match map.get("match") {
            None => MatchKind::Prefix,
            Some(value) => match as_str(value, "match")? {
                "exact" => MatchKind::Exact,
                "prefix" => MatchKind::Prefix,
                "regex" => MatchKind::Regex,
                other => {
                    return Err(ProxyError::new(format!(
                        "match {other:?} 无效（支持 exact/prefix/regex）"
                    )));
                }
            },
        };
        let regex = if matches!(match_kind, MatchKind::Regex) {
            Some(Regex::new(pattern).map_err(|err| {
                ProxyError::new(format!("代理 regex pattern 无效: {err}"))
            })?)
        } else {
            None
        };

        let methods = match map.get("methods") {
            None => None,
            Some(value) => Some(parse_methods(value, "methods", false, true)?),
        };

        let upstreams = parse_upstreams(
            map.get("upstreams")
                .ok_or_else(|| ProxyError::new("缺少 upstreams 配置"))?,
        )?;

        let load_balancer = match map.get("loadBalancer") {
            None => LoadBalancerKind::WeightedRoundRobin,
            Some(value) => match as_str(value, "loadBalancer")? {
                "roundRobin" => LoadBalancerKind::RoundRobin,
                "weightedRoundRobin" => LoadBalancerKind::WeightedRoundRobin,
                "leastConn" => LoadBalancerKind::LeastConn,
                "random" => LoadBalancerKind::Random,
                other => {
                    return Err(ProxyError::new(format!(
                        "loadBalancer {other:?} 无效"
                    )));
                }
            },
        };

        let health_check = match map.get("healthCheck") {
            None => HealthCheckConfig::default(),
            Some(value) => parse_health_check(value)?,
        };

        let rewrite = match map.get("rewrite") {
            None => RewriteConfig::default(),
            Some(value) => parse_rewrite(value)?,
        };

        let preserve_host = match map.get("preserveHost") {
            None => false,
            Some(value) => as_bool(value, "preserveHost")?,
        };

        let host = match map.get("host") {
            None => None,
            Some(value) => {
                let host = as_str(value, "host")?;
                if host.contains(['\r', '\n']) {
                    return Err(ProxyError::new("host 无效"));
                }
                Some(host.to_string())
            }
        };

        let (request_headers, response_headers) = match map.get("headers") {
            None => (HeaderRules::default(), HeaderRules::default()),
            Some(value) => parse_headers(value)?,
        };

        let timeouts = match map.get("timeouts") {
            None => TimeoutConfig::default(),
            Some(value) => parse_timeouts(value)?,
        };

        let retry = match map.get("retry") {
            None => RetryConfig::default(),
            Some(value) => parse_retry(value)?,
        };

        let tls = match map.get("tls") {
            None => TlsRuntime::compile(false, "", "", "", "")?,
            Some(value) => parse_tls(value)?,
        };

        let websocket = match map.get("websocket") {
            None => true,
            Some(value) => as_bool(value, "websocket")?,
        };

        let streaming = match map.get("streaming") {
            None => StreamingConfig::default(),
            Some(value) => parse_streaming(value)?,
        };

        let compression_gzip = match map.get("compression") {
            None => false,
            Some(value) => parse_compression(value)?,
        };

        let max_body_bytes = match map.get("maxBodyBytes") {
            None => DEFAULT_MAX_BODY_BYTES,
            Some(value) => {
                let n = as_i64(value, "maxBodyBytes")?;
                if n <= 0 {
                    return Err(ProxyError::new("maxBodyBytes 必须是正整数"));
                }
                n as u64
            }
        };

        let error_response = match map.get("errorResponse") {
            None => ErrorResponseConfig::default(),
            Some(value) => parse_error_response(value)?,
        };
        let basic_auth = match map.get("basicAuth") {
            None => None,
            Some(value) => Some(parse_basic_auth(value)?),
        };

        Ok(Self {
            pattern: pattern.to_string(),
            match_kind,
            regex,
            methods,
            upstreams,
            load_balancer,
            health_check,
            rewrite,
            preserve_host,
            host,
            request_headers,
            response_headers,
            timeouts,
            retry,
            tls,
            websocket,
            streaming,
            compression_gzip,
            max_body_bytes,
            error_response,
            basic_auth,
        })
    }
}

fn as_object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>, ProxyError> {
    value
        .as_object()
        .ok_or_else(|| ProxyError::new(format!("{label} 必须是对象")))
}

fn check_keys(
    map: &Map<String, Value>,
    allowed: &[&str],
    label: &str,
) -> Result<(), ProxyError> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ProxyError::new(format!(
                "{label} 包含未知字段 {key:?}"
            )));
        }
    }
    Ok(())
}

fn as_str<'a>(value: &'a Value, label: &str) -> Result<&'a str, ProxyError> {
    value
        .as_str()
        .ok_or_else(|| ProxyError::new(format!("{label} 必须是字符串")))
}

fn as_bool(value: &Value, label: &str) -> Result<bool, ProxyError> {
    value
        .as_bool()
        .ok_or_else(|| ProxyError::new(format!("{label} 必须是布尔值")))
}

fn as_i64(value: &Value, label: &str) -> Result<i64, ProxyError> {
    if let Some(number) = value.as_i64() {
        return Ok(number);
    }
    if let Some(number) = value.as_u64() {
        return i64::try_from(number)
            .map_err(|_| ProxyError::new(format!("{label} 超出范围")));
    }
    Err(ProxyError::new(format!("{label} 必须是整数")))
}

fn as_duration_ms(
    value: &Value,
    label: &str,
    min_ms: i64,
    max_ms: i64,
) -> Result<Duration, ProxyError> {
    let n = as_i64(value, label)?;
    if n < min_ms {
        return Err(ProxyError::new(format!("{label} 必须 >= {min_ms}")));
    }
    if n > max_ms {
        return Err(ProxyError::new(format!("{label} 过大")));
    }
    Ok(Duration::from_millis(n as u64))
}

fn is_standard_method(method: &str) -> bool {
    matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    )
}

fn parse_methods(
    value: &Value,
    label: &str,
    allow_empty: bool,
    reject_duplicates: bool,
) -> Result<HashSet<Method>, ProxyError> {
    let list = value
        .as_array()
        .ok_or_else(|| ProxyError::new(format!("{label} 必须是字符串数组")))?;
    if !allow_empty && list.is_empty() {
        return Err(ProxyError::new(format!("{label} 不能为空数组")));
    }
    let mut methods = HashSet::new();
    for item in list {
        let raw = as_str(item, label)?;
        let upper = raw.trim().to_ascii_uppercase();
        if !is_standard_method(&upper) {
            return Err(ProxyError::new(format!(
                "{label} 包含不支持的方法 {raw:?}"
            )));
        }
        let method = Method::from_bytes(upper.as_bytes())
            .map_err(|_| ProxyError::new(format!("{label} 包含不支持的方法 {raw:?}")))?;
        if reject_duplicates && !methods.insert(method.clone()) {
            return Err(ProxyError::new(format!(
                "{label} 中方法 {upper:?} 重复"
            )));
        }
        methods.insert(method);
    }
    Ok(methods)
}

fn parse_status_list(
    value: &Value,
    label: &str,
    allow_empty: bool,
) -> Result<Vec<u16>, ProxyError> {
    let list = value
        .as_array()
        .ok_or_else(|| ProxyError::new(format!("{label} 必须是状态码数组")))?;
    if !allow_empty && list.is_empty() {
        return Err(ProxyError::new(format!(
            "{label} 必须是非空状态码数组"
        )));
    }
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let n = as_i64(item, label)?;
        if !(100..=599).contains(&n) {
            return Err(ProxyError::new(format!(
                "{label} 状态码必须在 100-599"
            )));
        }
        out.push(n as u16);
    }
    Ok(out)
}

fn parse_upstreams(value: &Value) -> Result<Vec<UpstreamConfig>, ProxyError> {
    let list = value
        .as_array()
        .ok_or_else(|| ProxyError::new("upstreams 必须是非空数组"))?;
    if list.is_empty() {
        return Err(ProxyError::new("upstreams 不能为空"));
    }
    let mut upstreams = Vec::with_capacity(list.len());
    for (idx, item) in list.iter().enumerate() {
        let label = format!("upstreams[{idx}]");
        let (raw_url, weight, backup) = match item {
            Value::String(url) => (url.as_str(), 1i64, false),
            Value::Object(obj) => {
                check_keys(obj, &["url", "weight", "backup"], &label)?;
                let raw_url = obj
                    .get("url")
                    .ok_or_else(|| ProxyError::new(format!("{label}.url 必须是字符串")))?;
                let raw_url = as_str(raw_url, &format!("{label}.url"))?;
                let weight = match obj.get("weight") {
                    None => 1,
                    Some(value) => {
                        let n = as_i64(value, &format!("{label}.weight"))?;
                        if n <= 0 || n > i64::from(u32::MAX) {
                            return Err(ProxyError::new(format!(
                                "{label}.weight 必须是正整数"
                            )));
                        }
                        n
                    }
                };
                let backup = match obj.get("backup") {
                    None => false,
                    Some(value) => as_bool(value, &format!("{label}.backup"))?,
                };
                (raw_url, weight, backup)
            }
            _ => {
                return Err(ProxyError::new(format!(
                    "{label} 必须是 URL 字符串或对象"
                )));
            }
        };
        let raw_trimmed = raw_url.trim();
        let url = Url::parse(raw_trimmed)
            .map_err(|_| ProxyError::new(format!("{label}.url 无效（必须是 http/https URL）")))?;
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(ProxyError::new(format!(
                "{label}.url 无效（必须是 http/https URL）"
            )));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(ProxyError::new(format!(
                "{label}.url 无效（缺少主机）"
            )));
        }
        let authority = raw_trimmed
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or("")
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.contains('@') || !url.username().is_empty() || url.password().is_some() {
            return Err(ProxyError::new(format!(
                "{label}.url 不能包含用户信息"
            )));
        }
        if url.query().is_some() {
            return Err(ProxyError::new(format!("{label}.url 不能包含查询串")));
        }
        if url.fragment().is_some() {
            return Err(ProxyError::new(format!("{label}.url 不能包含锚点")));
        }
        let base_path = percent_decode_str(url.path())
            .decode_utf8()
            .map_err(|_| ProxyError::new(format!("{label}.url 路径编码无效")))?
            .into_owned();
        upstreams.push(UpstreamConfig {
            url,
            base_path,
            weight: weight as u32,
            backup,
        });
    }
    Ok(upstreams)
}

fn parse_health_check(value: &Value) -> Result<HealthCheckConfig, ProxyError> {
    let map = as_object(value, "healthCheck")?;
    check_keys(
        map,
        &[
            "enabled",
            "path",
            "intervalMs",
            "timeoutMs",
            "unhealthyAfter",
            "healthyAfter",
            "expectedStatus",
        ],
        "healthCheck",
    )?;
    let mut cfg = HealthCheckConfig {
        enabled: true,
        ..HealthCheckConfig::default()
    };
    if let Some(value) = map.get("enabled") {
        cfg.enabled = as_bool(value, "healthCheck.enabled")?;
    }
    if let Some(value) = map.get("path") {
        let path = as_str(value, "healthCheck.path")?;
        if !path.starts_with('/') {
            return Err(ProxyError::new("healthCheck.path 必须以 / 开头"));
        }
        cfg.path = path.to_string();
    }
    if let Some(value) = map.get("intervalMs") {
        cfg.interval = as_duration_ms(
            value,
            "healthCheck.intervalMs",
            100,
            MAX_PROXY_DURATION_MS,
        )?;
    }
    if let Some(value) = map.get("timeoutMs") {
        cfg.timeout = as_duration_ms(
            value,
            "healthCheck.timeoutMs",
            50,
            MAX_PROXY_DURATION_MS,
        )?;
    }
    if let Some(value) = map.get("unhealthyAfter") {
        let n = as_i64(value, "healthCheck.unhealthyAfter")?;
        if n < 1 || n > i64::from(u32::MAX) {
            return Err(ProxyError::new(
                "healthCheck.unhealthyAfter 必须 >= 1",
            ));
        }
        cfg.unhealthy_after = n as u32;
    }
    if let Some(value) = map.get("healthyAfter") {
        let n = as_i64(value, "healthCheck.healthyAfter")?;
        if n < 1 || n > i64::from(u32::MAX) {
            return Err(ProxyError::new(
                "healthCheck.healthyAfter 必须 >= 1",
            ));
        }
        cfg.healthy_after = n as u32;
    }
    if let Some(value) = map.get("expectedStatus") {
        cfg.expected_status = Some(parse_status_list(
            value,
            "healthCheck.expectedStatus",
            false,
        )?);
    }
    Ok(cfg)
}

fn parse_rewrite(value: &Value) -> Result<RewriteConfig, ProxyError> {
    let map = as_object(value, "rewrite")?;
    check_keys(
        map,
        &[
            "stripPrefix",
            "pathRegex",
            "replacement",
            "addPrefix",
            "query",
        ],
        "rewrite",
    )?;
    let mut cfg = RewriteConfig::default();
    if let Some(value) = map.get("stripPrefix") {
        let prefix = as_str(value, "rewrite.stripPrefix")?;
        if !prefix.starts_with('/') {
            return Err(ProxyError::new(
                "rewrite.stripPrefix 必须以 / 开头",
            ));
        }
        cfg.strip_prefix = prefix.to_string();
    }
    if let Some(value) = map.get("addPrefix") {
        let prefix = as_str(value, "rewrite.addPrefix")?;
        if !prefix.is_empty() && !prefix.starts_with('/') {
            return Err(ProxyError::new(
                "rewrite.addPrefix 必须为空或以 / 开头",
            ));
        }
        cfg.add_prefix = prefix.to_string();
    }
    let has_regex = map.contains_key("pathRegex");
    let has_replacement = map.contains_key("replacement");
    if has_regex != has_replacement {
        return Err(ProxyError::new(
            "rewrite.pathRegex 与 rewrite.replacement 必须同时配置",
        ));
    }
    if has_regex {
        let pattern = as_str(
            map.get("pathRegex").expect("checked presence"),
            "rewrite.pathRegex",
        )?;
        let replacement = as_str(
            map.get("replacement").expect("checked presence"),
            "rewrite.replacement",
        )?;
        cfg.path_regex = Some(Regex::new(pattern).map_err(|err| {
            ProxyError::new(format!("rewrite.pathRegex 无效: {err}"))
        })?);
        cfg.replacement = replacement.to_string();
    }
    if let Some(value) = map.get("query") {
        cfg.query = parse_query_rules(value)?;
    }
    Ok(cfg)
}

fn validate_query_key(key: &str, label: &str) -> Result<(), ProxyError> {
    if key.is_empty() || key.contains(['\r', '\n', '\0']) {
        return Err(ProxyError::new(format!(
            "{label} 参数名 {key:?} 无效"
        )));
    }
    Ok(())
}

fn parse_query_value(value: &Value, label: &str) -> Result<Vec<String>, ProxyError> {
    match value {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    ProxyError::new(format!("{label} 必须是字符串或字符串数组"))
                })
            })
            .collect(),
        _ => Err(ProxyError::new(format!(
            "{label} 必须是字符串或字符串数组"
        ))),
    }
}

fn parse_query_rules(value: &Value) -> Result<QueryRules, ProxyError> {
    let map = as_object(value, "rewrite.query")?;
    check_keys(map, &["set", "add", "remove"], "rewrite.query")?;
    let mut rules = QueryRules::default();
    if let Some(value) = map.get("remove") {
        let list = value
            .as_array()
            .ok_or_else(|| ProxyError::new("rewrite.query.remove 必须是字符串数组"))?;
        for item in list {
            let key = as_str(item, "rewrite.query.remove")?;
            validate_query_key(key, "rewrite.query.remove")?;
            rules.remove.push(key.to_string());
        }
    }
    for (field, dest) in [
        ("set", &mut rules.set),
        ("add", &mut rules.add),
    ] {
        if let Some(value) = map.get(field) {
            let label = format!("rewrite.query.{field}");
            let obj = as_object(value, &label)?;
            for (key, raw) in obj {
                validate_query_key(key, &label)?;
                let values = parse_query_value(raw, &format!("{label}.{key}"))?;
                dest.push((key.clone(), values));
            }
        }
    }
    Ok(rules)
}

fn is_http_token(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn validate_header_name(raw: &str, label: &str) -> Result<HeaderName, ProxyError> {
    if !is_http_token(raw) {
        return Err(ProxyError::new(format!(
            "{label} 头名 {raw:?} 无效"
        )));
    }
    HeaderName::from_bytes(raw.as_bytes())
        .map_err(|_| ProxyError::new(format!("{label} 头名 {raw:?} 无效")))
}

fn is_hop_by_hop_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "connection"
            | "keep-alive"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "proxy-connection"
            | "proxy-authenticate"
            | "proxy-authorization"
    ) || lower.starts_with("proxy-")
}

fn parse_header_values(
    value: &Value,
    label: &str,
    header_name: &str,
) -> Result<Vec<HeaderValue>, ProxyError> {
    let raw_values = parse_query_value(value, label)?;
    let mut out = Vec::with_capacity(raw_values.len());
    for raw in raw_values {
        if raw.contains(['\r', '\n']) {
            return Err(ProxyError::new(format!(
                "{label} 头 {header_name:?} 值包含非法换行"
            )));
        }
        let value = HeaderValue::from_str(&raw)
            .map_err(|_| ProxyError::new(format!("{label} 头 {header_name:?} 值无效")))?;
        out.push(value);
    }
    Ok(out)
}

fn parse_header_rule_map(
    value: &Value,
    label: &str,
) -> Result<Vec<(HeaderName, Vec<HeaderValue>)>, ProxyError> {
    let obj = as_object(value, label)?;
    let mut out = Vec::with_capacity(obj.len());
    for (key, raw) in obj {
        let name = validate_header_name(key, label)?;
        if is_hop_by_hop_name(key) {
            return Err(ProxyError::new(format!(
                "{label} 不允许设置 hop-by-hop 头 {key:?}"
            )));
        }
        let values = parse_header_values(raw, label, key)?;
        out.push((name, values));
    }
    Ok(out)
}

fn parse_header_rules(value: &Value, label: &str) -> Result<HeaderRules, ProxyError> {
    let map = as_object(value, label)?;
    check_keys(map, &["set", "add", "remove"], label)?;
    let mut rules = HeaderRules::default();
    if let Some(value) = map.get("remove") {
        let list = value
            .as_array()
            .ok_or_else(|| ProxyError::new(format!("{label}.remove 必须是字符串数组")))?;
        for item in list {
            let raw = as_str(item, &format!("{label}.remove"))?;
            rules.remove.push(validate_header_name(raw, &format!("{label}.remove"))?);
        }
    }
    if let Some(value) = map.get("set") {
        rules.set = parse_header_rule_map(value, &format!("{label}.set"))?;
    }
    if let Some(value) = map.get("add") {
        rules.add = parse_header_rule_map(value, &format!("{label}.add"))?;
    }
    Ok(rules)
}

fn parse_headers(value: &Value) -> Result<(HeaderRules, HeaderRules), ProxyError> {
    let map = as_object(value, "headers")?;
    check_keys(map, &["request", "response"], "headers")?;
    let request = match map.get("request") {
        None => HeaderRules::default(),
        Some(value) => parse_header_rules(value, "headers.request")?,
    };
    let response = match map.get("response") {
        None => HeaderRules::default(),
        Some(value) => parse_header_rules(value, "headers.response")?,
    };
    Ok((request, response))
}

fn parse_timeouts(value: &Value) -> Result<TimeoutConfig, ProxyError> {
    let map = as_object(value, "timeouts")?;
    check_keys(map, &["connectMs", "responseMs", "idleMs"], "timeouts")?;
    let mut cfg = TimeoutConfig::default();
    if let Some(value) = map.get("connectMs") {
        cfg.connect = as_duration_ms(value, "timeouts.connectMs", 1, MAX_PROXY_DURATION_MS)?;
    }
    if let Some(value) = map.get("responseMs") {
        cfg.response =
            as_duration_ms(value, "timeouts.responseMs", 1, MAX_PROXY_DURATION_MS)?;
    }
    if let Some(value) = map.get("idleMs") {
        cfg.idle = as_duration_ms(value, "timeouts.idleMs", 1, MAX_PROXY_DURATION_MS)?;
    }
    Ok(cfg)
}

fn parse_retry(value: &Value) -> Result<RetryConfig, ProxyError> {
    let map = as_object(value, "retry")?;
    check_keys(
        map,
        &["attempts", "methods", "statuses", "backoffMs"],
        "retry",
    )?;
    let mut cfg = RetryConfig::default();
    if let Some(value) = map.get("attempts") {
        let n = as_i64(value, "retry.attempts")?;
        if !(1..=10).contains(&n) {
            return Err(ProxyError::new(
                "retry.attempts 必须是 1-10 的整数",
            ));
        }
        cfg.attempts = n as u8;
    }
    if let Some(value) = map.get("methods") {
        cfg.methods = parse_methods(value, "retry.methods", true, false)?;
    }
    if let Some(value) = map.get("statuses") {
        let list = parse_status_list(value, "retry.statuses", true)?;
        cfg.statuses = list
            .into_iter()
            .map(|code| StatusCode::from_u16(code).expect("validated status"))
            .collect();
    }
    if let Some(value) = map.get("backoffMs") {
        let n = as_i64(value, "retry.backoffMs")?;
        if n < 0 {
            return Err(ProxyError::new("retry.backoffMs 必须是非负整数"));
        }
        if n > MAX_PROXY_DURATION_MS / 10 {
            return Err(ProxyError::new("retry.backoffMs 过大"));
        }
        cfg.backoff = Duration::from_millis(n as u64);
    }
    Ok(cfg)
}

fn parse_tls(value: &Value) -> Result<TlsRuntime, ProxyError> {
    let map = as_object(value, "tls")?;
    check_keys(
        map,
        &[
            "insecureSkipVerify",
            "serverName",
            "caPem",
            "clientCertPem",
            "clientKeyPem",
        ],
        "tls",
    )?;
    let insecure_skip_verify = match map.get("insecureSkipVerify") {
        None => false,
        Some(value) => as_bool(value, "tls.insecureSkipVerify")?,
    };
    let string_field = |key: &str| -> Result<String, ProxyError> {
        match map.get(key) {
            None => Ok(String::new()),
            Some(value) => Ok(as_str(value, &format!("tls.{key}"))?.to_string()),
        }
    };
    let server_name = string_field("serverName")?;
    let ca_pem = string_field("caPem")?;
    let client_cert_pem = string_field("clientCertPem")?;
    let client_key_pem = string_field("clientKeyPem")?;
    TlsRuntime::compile(
        insecure_skip_verify,
        &server_name,
        &ca_pem,
        &client_cert_pem,
        &client_key_pem,
    )
}

fn parse_streaming(value: &Value) -> Result<StreamingConfig, ProxyError> {
    let map = as_object(value, "streaming")?;
    check_keys(map, &["flushIntervalMs"], "streaming")?;
    let mut cfg = StreamingConfig::default();
    if let Some(value) = map.get("flushIntervalMs") {
        let n = as_i64(value, "streaming.flushIntervalMs")?;
        if n < -1 {
            return Err(ProxyError::new(
                "streaming.flushIntervalMs 必须 >= -1",
            ));
        }
        if n > 0 && n > MAX_PROXY_DURATION_MS {
            return Err(ProxyError::new(
                "streaming.flushIntervalMs 过大",
            ));
        }
        cfg.flush_interval_ms = n;
    }
    Ok(cfg)
}

fn parse_compression(value: &Value) -> Result<bool, ProxyError> {
    let map = as_object(value, "compression")?;
    check_keys(map, &["gzip"], "compression")?;
    match map.get("gzip") {
        None => Ok(false),
        Some(value) => as_bool(value, "compression.gzip"),
    }
}

fn parse_basic_auth(value: &Value) -> Result<BasicAuthConfig, ProxyError> {
    let map = as_object(value, "basicAuth")?;
    check_keys(map, &["realm", "users"], "basicAuth")?;
    let realm = match map.get("realm") {
        None => "Restricted".to_string(),
        Some(value) => {
            let realm = as_str(value, "basicAuth.realm")?;
            if realm.is_empty()
                || realm
                    .chars()
                    .any(|c| !(0x20..=0x7e).contains(&(c as u32)) || c == '"' || c == '\\')
            {
                return Err(ProxyError::new("basicAuth.realm 无效"));
            }
            realm.to_string()
        }
    };
    let users_value = map
        .get("users")
        .ok_or_else(|| ProxyError::new("basicAuth.users 必须是非空对象"))?;
    let users_map = as_object(users_value, "basicAuth.users")?;
    if users_map.is_empty() {
        return Err(ProxyError::new("basicAuth.users 不能为空"));
    }
    let mut users = Vec::with_capacity(users_map.len());
    for (username, raw_password) in users_map {
        if username.is_empty() {
            return Err(ProxyError::new("basicAuth.users 用户名不能为空"));
        }
        if username.contains(':') || username.chars().any(char::is_control) {
            return Err(ProxyError::new("basicAuth.users 用户名无效"));
        }
        let password = raw_password
            .as_str()
            .ok_or_else(|| ProxyError::new("basicAuth.users 密码必须是字符串"))?;
        if password.is_empty() {
            return Err(ProxyError::new("basicAuth.users 密码不能为空"));
        }
        if password.contains(['\r', '\n', '\0']) {
            return Err(ProxyError::new("basicAuth.users 密码包含非法字符"));
        }
        users.push((username.clone(), password.to_string()));
    }
    Ok(BasicAuthConfig { realm, users })
}

fn parse_error_response(value: &Value) -> Result<ErrorResponseConfig, ProxyError> {
    let map = as_object(value, "errorResponse")?;
    check_keys(map, &["status", "body", "headers"], "errorResponse")?;
    let mut cfg = ErrorResponseConfig::default();
    if let Some(value) = map.get("status") {
        let n = as_i64(value, "errorResponse.status")?;
        if !(400..=599).contains(&n) {
            return Err(ProxyError::new(
                "errorResponse.status 必须是 400-599 的整数",
            ));
        }
        cfg.status = StatusCode::from_u16(n as u16).expect("validated status");
    }
    if let Some(value) = map.get("body") {
        cfg.body = as_str(value, "errorResponse.body")?.to_string();
    }
    if let Some(value) = map.get("headers") {
        let obj = as_object(value, "errorResponse.headers")?;
        let mut headers = Vec::with_capacity(obj.len());
        for (key, raw) in obj {
            let name = validate_header_name(key, "errorResponse.headers")?;
            if is_hop_by_hop_name(key) {
                return Err(ProxyError::new(format!(
                    "errorResponse.headers 不允许设置 hop-by-hop 头 {key:?}"
                )));
            }
            let values = parse_header_values(raw, "errorResponse.headers", key)?;
            headers.push((name, values));
        }
        cfg.headers = headers;
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn minimal_config_uses_documented_defaults() {
        let cfg = ProxyConfig::parse(
            "/api",
            json!({"upstreams": ["http://127.0.0.1:9001"]}),
        )
        .expect("minimal config");
        assert_eq!(cfg.pattern, "/api");
        assert!(matches!(cfg.match_kind, MatchKind::Prefix));
        assert!(cfg.methods.is_none());
        assert!(matches!(cfg.load_balancer, LoadBalancerKind::WeightedRoundRobin));
        assert_eq!(cfg.timeouts.connect, Duration::from_millis(5000));
        assert_eq!(cfg.timeouts.response, Duration::from_millis(30000));
        assert_eq!(cfg.timeouts.idle, Duration::from_millis(60000));
        assert_eq!(cfg.retry.attempts, 1);
        assert!(cfg.retry.methods.contains(&Method::GET));
        assert!(cfg.retry.methods.contains(&Method::HEAD));
        assert!(cfg.retry.methods.contains(&Method::OPTIONS));
        assert!(!cfg.retry.methods.contains(&Method::POST));
        assert!(cfg.retry.statuses.contains(&StatusCode::BAD_GATEWAY));
        assert!(cfg.retry.statuses.contains(&StatusCode::SERVICE_UNAVAILABLE));
        assert!(cfg.retry.statuses.contains(&StatusCode::GATEWAY_TIMEOUT));
        assert_eq!(cfg.retry.backoff, Duration::ZERO);
        assert!(cfg.websocket);
        assert_eq!(cfg.streaming.flush_interval_ms, -1);
        assert!(!cfg.compression_gzip);
        assert_eq!(cfg.max_body_bytes, 10 * 1024 * 1024);
        assert_eq!(cfg.error_response.status, StatusCode::BAD_GATEWAY);
        assert_eq!(cfg.error_response.body, "Bad Gateway");
        assert!(!cfg.health_check.enabled);
        assert_eq!(cfg.upstreams.len(), 1);
        assert_eq!(cfg.upstreams[0].weight, 1);
        assert!(!cfg.upstreams[0].backup);
        assert!(cfg.basic_auth.is_none());
    }

    #[test]
    fn health_check_object_enables_with_defaults() {
        let cfg = ProxyConfig::parse(
            "/api",
            json!({
                "upstreams": ["http://127.0.0.1:9001"],
                "healthCheck": {}
            }),
        )
        .expect("health config");
        assert!(cfg.health_check.enabled);
        assert_eq!(cfg.health_check.path, "/");
        assert_eq!(cfg.health_check.interval, Duration::from_millis(5000));
        assert_eq!(cfg.health_check.timeout, Duration::from_millis(2000));
        assert_eq!(cfg.health_check.unhealthy_after, 3);
        assert_eq!(cfg.health_check.healthy_after, 2);
        assert!(cfg.health_check.expected_status.is_none());

        let disabled = ProxyConfig::parse(
            "/api",
            json!({
                "upstreams": ["http://127.0.0.1:9001"],
                "healthCheck": {"enabled": false}
            }),
        )
        .expect("disabled health config");
        assert!(!disabled.health_check.enabled);
    }

    #[test]
    fn rejects_invalid_configs_with_field_errors() {
        type Mutation = Box<dyn Fn(&mut serde_json::Map<String, serde_json::Value>)>;
        let base = || json!({"upstreams": ["http://127.0.0.1:9001"]});

        let cases: Vec<(&str, &str, Mutation, &str)> = vec![
            (
                "bad pattern",
                "api",
                Box::new(|_| {}),
                "pattern",
            ),
            (
                "unknown field",
                "/api",
                Box::new(|c| {
                    c.insert("nope".into(), json!(1));
                }),
                "未知字段",
            ),
            (
                "missing upstreams",
                "/api",
                Box::new(|c| {
                    c.remove("upstreams");
                }),
                "upstreams",
            ),
            (
                "empty upstreams",
                "/api",
                Box::new(|c| {
                    c.insert("upstreams".into(), json!([]));
                }),
                "upstreams",
            ),
            (
                "invalid upstream scheme",
                "/api",
                Box::new(|c| {
                    c.insert("upstreams".into(), json!(["ftp://x"]));
                }),
                "http/https",
            ),
            (
                "upstream userinfo",
                "/api",
                Box::new(|c| {
                    c.insert("upstreams".into(), json!(["http://u:p@x/"]));
                }),
                "用户信息",
            ),
            (
                "upstream query",
                "/api",
                Box::new(|c| {
                    c.insert("upstreams".into(), json!(["http://x/?a=1"]));
                }),
                "查询",
            ),
            (
                "upstream fragment",
                "/api",
                Box::new(|c| {
                    c.insert("upstreams".into(), json!(["http://x/#a"]));
                }),
                "锚点",
            ),
            (
                "upstream weight",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "upstreams".into(),
                        json!([{"url": "http://127.0.0.1:9001", "weight": 0}]),
                    );
                }),
                "weight",
            ),
            (
                "upstream unknown field",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "upstreams".into(),
                        json!([{"url": "http://127.0.0.1:9001", "x": 1}]),
                    );
                }),
                "未知字段",
            ),
            (
                "bad match",
                "/api",
                Box::new(|c| {
                    c.insert("match".into(), json!("glob"));
                }),
                "match",
            ),
            (
                "bad regex",
                "/api/[",
                Box::new(|c| {
                    c.insert("match".into(), json!("regex"));
                }),
                "regex",
            ),
            (
                "methods empty",
                "/api",
                Box::new(|c| {
                    c.insert("methods".into(), json!([]));
                }),
                "methods",
            ),
            (
                "methods invalid",
                "/api",
                Box::new(|c| {
                    c.insert("methods".into(), json!(["TRACE"]));
                }),
                "方法",
            ),
            (
                "methods duplicate",
                "/api",
                Box::new(|c| {
                    c.insert("methods".into(), json!(["GET", "get"]));
                }),
                "重复",
            ),
            (
                "bad loadBalancer",
                "/api",
                Box::new(|c| {
                    c.insert("loadBalancer".into(), json!("hash"));
                }),
                "loadBalancer",
            ),
            (
                "health unknown field",
                "/api",
                Box::new(|c| {
                    c.insert("healthCheck".into(), json!({"enabled": true, "x": 1}));
                }),
                "未知字段",
            ),
            (
                "health expected empty",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "healthCheck".into(),
                        json!({"enabled": true, "expectedStatus": []}),
                    );
                }),
                "expectedStatus",
            ),
            (
                "health expected range",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "healthCheck".into(),
                        json!({"enabled": true, "expectedStatus": [99]}),
                    );
                }),
                "100",
            ),
            (
                "health interval",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "healthCheck".into(),
                        json!({"enabled": true, "intervalMs": 10}),
                    );
                }),
                "intervalMs",
            ),
            (
                "health interval overflow",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "healthCheck".into(),
                        json!({"enabled": true, "intervalMs": 999999999999999i64}),
                    );
                }),
                "过大",
            ),
            (
                "timeout overflow",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "timeouts".into(),
                        json!({"responseMs": 999999999999999i64}),
                    );
                }),
                "过大",
            ),
            (
                "stream flush overflow",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "streaming".into(),
                        json!({"flushIntervalMs": 999999999999999i64}),
                    );
                }),
                "过大",
            ),
            (
                "backoff overflow",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "retry".into(),
                        json!({"backoffMs": 999999999999999i64}),
                    );
                }),
                "过大",
            ),
            (
                "rewrite unknown field",
                "/api",
                Box::new(|c| {
                    c.insert("rewrite".into(), json!({"x": 1}));
                }),
                "未知字段",
            ),
            (
                "rewrite strip prefix",
                "/api",
                Box::new(|c| {
                    c.insert("rewrite".into(), json!({"stripPrefix": "api"}));
                }),
                "stripPrefix",
            ),
            (
                "rewrite regex pair",
                "/api",
                Box::new(|c| {
                    c.insert("rewrite".into(), json!({"pathRegex": "^/a"}));
                }),
                "同时配置",
            ),
            (
                "rewrite query key",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "rewrite".into(),
                        json!({"query": {"remove": [""]}}),
                    );
                }),
                "参数名",
            ),
            (
                "rewrite query newline",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "rewrite".into(),
                        json!({"query": {"set": {"a\nb": "x"}}}),
                    );
                }),
                "参数名",
            ),
            (
                "header invalid name",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "headers".into(),
                        json!({"request": {"set": {"Bad Header": "v"}}}),
                    );
                }),
                "头名",
            ),
            (
                "header crlf",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "headers".into(),
                        json!({"request": {"set": {"X-A": "a\r\nb"}}}),
                    );
                }),
                "换行",
            ),
            (
                "header hop by hop",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "headers".into(),
                        json!({"response": {"set": {"Connection": "close"}}}),
                    );
                }),
                "hop-by-hop",
            ),
            (
                "timeouts bad",
                "/api",
                Box::new(|c| {
                    c.insert("timeouts".into(), json!({"responseMs": 0}));
                }),
                "responseMs",
            ),
            (
                "retry attempts",
                "/api",
                Box::new(|c| {
                    c.insert("retry".into(), json!({"attempts": 11}));
                }),
                "attempts",
            ),
            (
                "retry status",
                "/api",
                Box::new(|c| {
                    c.insert("retry".into(), json!({"statuses": [600]}));
                }),
                "状态码",
            ),
            (
                "tls bad ca",
                "/api",
                Box::new(|c| {
                    c.insert("tls".into(), json!({"caPem": "not pem"}));
                }),
                "caPem",
            ),
            (
                "tls pair",
                "/api",
                Box::new(|c| {
                    c.insert("tls".into(), json!({"clientCertPem": "x"}));
                }),
                "成对",
            ),
            (
                "tls bad pair",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "tls".into(),
                        json!({"clientCertPem": "x", "clientKeyPem": "y"}),
                    );
                }),
                "客户端证书",
            ),
            (
                "error status",
                "/api",
                Box::new(|c| {
                    c.insert("errorResponse".into(), json!({"status": 200}));
                }),
                "status",
            ),
            (
                "error header hop",
                "/api",
                Box::new(|c| {
                    c.insert(
                        "errorResponse".into(),
                        json!({"headers": {"Transfer-Encoding": "chunked"}}),
                    );
                }),
                "hop-by-hop",
            ),
            (
                "maxBodyBytes",
                "/api",
                Box::new(|c| {
                    c.insert("maxBodyBytes".into(), json!(0));
                }),
                "maxBodyBytes",
            ),
            (
                "null field type",
                "/api",
                Box::new(|c| {
                    c.insert("match".into(), json!(null));
                }),
                "match",
            ),
        ];

        for (name, pattern, mutate, want) in cases {
            let mut value = base();
            let obj = value.as_object_mut().expect("base object");
            mutate(obj);
            let err = ProxyConfig::parse(pattern, value)
                .expect_err(&format!("case {name} should fail"))
                .to_string();
            assert!(
                err.contains(want),
                "case {name}: error {err:?} did not contain {want:?}"
            );
        }
    }

    #[test]
    fn tls_errors_do_not_echo_pem_secrets() {
        let mut value = json!({"upstreams": ["http://127.0.0.1:9001"], "tls": {"caPem": "SECRET_CA_PEM"}});
        let err = ProxyConfig::parse("/api", value.clone()).unwrap_err().to_string();
        assert!(!err.contains("SECRET_CA_PEM"), "error leaked ca fixture: {err}");

        value = json!({
            "upstreams": ["http://127.0.0.1:9001"],
            "tls": {"clientCertPem": "SECRET_CERT", "clientKeyPem": "SECRET_KEY"}
        });
        let err = ProxyConfig::parse("/api", value).unwrap_err().to_string();
        assert!(!err.contains("SECRET_CERT"), "error leaked cert fixture: {err}");
        assert!(!err.contains("SECRET_KEY"), "error leaked key fixture: {err}");
    }

    #[test]
    fn upstream_errors_do_not_echo_userinfo_credentials() {
        for url in [
            "ftp://user:SECRET_PASS@example.test/",
            "http://user:SECRET_PASS@",
            "http://user:SECRET_PASS@example.test/?x=1",
        ] {
            let err = ProxyConfig::parse(
                "/api",
                json!({"upstreams": [url]}),
            )
            .unwrap_err()
            .to_string();
            assert!(!err.contains("SECRET_PASS"), "{url}: leaked {err}");
            assert!(!err.contains("user"), "{url}: leaked userinfo {err}");
        }
    }

    #[test]
    fn basic_auth_defaults_and_custom_realm() {
        let cfg = ProxyConfig::parse(
            "/api",
            json!({
                "upstreams": ["http://127.0.0.1:9001"],
                "basicAuth": {"users": {"alice": "secret", "bob": "pa:ss"}}
            }),
        )
        .expect("basic auth config");
        let auth = cfg.basic_auth.as_ref().expect("basic auth");
        assert_eq!(auth.realm, "Restricted");
        assert_eq!(auth.users.len(), 2);
        assert!(auth.verify("alice", "secret"));
        assert!(auth.verify("bob", "pa:ss"));
        assert!(!auth.verify("alice", "wrong"));
        assert!(!auth.verify("Alice", "secret"));
        assert!(!auth.verify("nobody", "secret"));
        assert!(!auth.verify("alice", ""));
        let padded_password = format!("secret{}", "\0".repeat(256));
        let padded_user = format!("alice{}", "\0".repeat(256));
        assert!(!auth.verify("alice", &padded_password));
        assert!(!auth.verify(&padded_user, "secret"));
        assert!(!auth.verify("alice", &format!("secret{}", "\0".repeat(512))));

        let custom = ProxyConfig::parse(
            "/api",
            json!({
                "upstreams": ["http://127.0.0.1:9001"],
                "basicAuth": {"realm": "Admin Area", "users": {"alice": "secret"}}
            }),
        )
        .expect("custom realm");
        assert_eq!(custom.basic_auth.unwrap().realm, "Admin Area");
    }

    #[test]
    fn basic_auth_validation_errors() {
        let cases: Vec<(&str, serde_json::Value, &str)> = vec![
            ("null", json!(null), "basicAuth"),
            ("non-object", json!("x"), "basicAuth"),
            ("unknown field", json!({"users": {"alice": "SECRET_BASIC_PW"}, "x": 1}), "未知字段"),
            ("missing users", json!({}), "users"),
            ("empty users", json!({"users": {}}), "users"),
            ("non-string password", json!({"users": {"alice": 1}}), "users"),
            ("empty username", json!({"users": {"": "SECRET_BASIC_PW"}}), "users"),
            ("empty password", json!({"users": {"alice": ""}}), "users"),
            ("colon username", json!({"users": {"bad:name": "SECRET_BASIC_PW"}}), "users"),
            ("crlf username", json!({"users": {"bad\nname": "SECRET_BASIC_PW"}}), "users"),
            ("nul username", json!({"users": {"bad\u{0000}name": "SECRET_BASIC_PW"}}), "users"),
            ("control username", json!({"users": {"bad\u{0007}name": "SECRET_BASIC_PW"}}), "users"),
            ("crlf password", json!({"users": {"alice": "SECRET_BASIC_PW\r\n"}}), "users"),
            ("nul password", json!({"users": {"alice": "SECRET_BASIC_PW\u{0000}"}}), "users"),
            ("empty realm", json!({"realm": "", "users": {"alice": "SECRET_BASIC_PW"}}), "realm"),
            ("quote realm", json!({"realm": "bad\"realm", "users": {"alice": "SECRET_BASIC_PW"}}), "realm"),
            ("backslash realm", json!({"realm": "bad\\realm", "users": {"alice": "SECRET_BASIC_PW"}}), "realm"),
            ("crlf realm", json!({"realm": "bad\r\nrealm", "users": {"alice": "SECRET_BASIC_PW"}}), "realm"),
            ("non-ascii realm", json!({"realm": "管理", "users": {"alice": "SECRET_BASIC_PW"}}), "realm"),
        ];
        for (name, basic_auth, want) in cases {
            let err = ProxyConfig::parse(
                "/api",
                json!({"upstreams": ["http://127.0.0.1:9001"], "basicAuth": basic_auth}),
            )
            .expect_err(name)
            .to_string();
            assert!(
                err.contains(want),
                "case {name}: error {err:?} did not contain {want:?}"
            );
            assert!(
                !err.contains("SECRET_BASIC_PW"),
                "case {name}: error leaked password: {err}"
            );
        }
    }

    #[test]
    fn basic_auth_debug_is_redacted() {
        let cfg = ProxyConfig::parse(
            "/api",
            json!({
                "upstreams": ["http://127.0.0.1:9001"],
                "basicAuth": {
                    "realm": "Admin Area",
                    "users": {"alice": "SECRET_BASIC_PW"}
                }
            }),
        )
        .expect("basic auth config");
        let debug = format!("{:?}", cfg.basic_auth);
        let full_debug = format!("{cfg:?}");
        assert!(debug.contains("<redacted>"), "debug not redacted: {debug}");
        assert!(!debug.contains("alice"), "username leaked: {debug}");
        assert!(!debug.contains("SECRET_BASIC_PW"), "password leaked: {debug}");
        assert!(!full_debug.contains("SECRET_BASIC_PW"));
    }

    #[test]
    fn tls_debug_is_redacted() {
        let cfg = ProxyConfig::parse(
            "/api",
            json!({"upstreams": ["http://127.0.0.1:9001"]}),
        )
        .expect("default tls config");
        let debug = format!("{:?}", cfg.tls);
        assert!(debug.contains("<redacted>"), "debug not redacted: {debug}");
        assert!(!debug.contains("clientKey"));
    }
}
