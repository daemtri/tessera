//! Compiled proxy route runtime.

use std::net::IpAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use crate::balance::RouteBalancer;
use crate::config::ProxyConfig;

pub struct ProxyRoute {
    pub(crate) site_id: String,
    pub(crate) config: ProxyConfig,
    pub(crate) balancer: RouteBalancer,
}

impl ProxyRoute {
    pub(crate) fn new(site_id: String, config: ProxyConfig) -> Self {
        let balancer = RouteBalancer::new(config.upstreams.clone(), config.load_balancer);
        Self {
            site_id,
            config,
            balancer,
        }
    }

    pub fn pattern(&self) -> &str {
        &self.config.pattern
    }

    pub async fn handle(self: Arc<Self>, _req: Request, _peer_ip: Option<IpAddr>) -> Response {
        let mut response = Response::new(Body::from("Bad Gateway"));
        *response.status_mut() = StatusCode::BAD_GATEWAY;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        response
    }
}
