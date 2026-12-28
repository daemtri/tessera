//! Shared HTTP middleware: request ID and baseline security headers.

use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

const SECURITY_HEADERS: [(&str, &str); 3] = [
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "SAMEORIGIN"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
];

pub(crate) async fn request_middleware(mut req: Request, next: Next) -> Response {
    let request_id = req
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
        .map(str::to_string)
        .unwrap_or_else(|| format!("{:016x}", REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed)));
    req.extensions_mut().insert(RequestId(request_id.clone()));

    let mut resp = next.run(req).await;
    apply_security_headers(&mut resp);
    if !resp.headers().contains_key("x-request-id")
        && let Ok(value) = HeaderValue::from_str(&request_id)
    {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }
    resp
}

fn apply_security_headers(resp: &mut Response) {
    for (name, value) in SECURITY_HEADERS {
        if !resp.headers().contains_key(name) {
            resp.headers_mut().insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RequestId(pub String);
