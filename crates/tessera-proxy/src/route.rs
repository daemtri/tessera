//! Compiled proxy route runtime.

use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::Request;
use axum::response::Response;

use crate::balance::RouteBalancer;
use crate::client::ProxyClient;
use crate::config::ProxyConfig;
use crate::error;
use crate::forward;
use crate::headers;
use crate::health::HealthManager;
use crate::upgrade;

pub struct ProxyRoute {
    pub(crate) site_id: String,
    pub(crate) config: ProxyConfig,
    pub(crate) balancer: RouteBalancer,
    pub(crate) client: ProxyClient,
    pub(crate) health: HealthManager,
}

impl ProxyRoute {
    pub(crate) fn new(site_id: String, config: ProxyConfig) -> Self {
        let balancer = RouteBalancer::new(config.upstreams.clone(), config.load_balancer);
        let client = ProxyClient::new(&config);
        Self {
            site_id,
            config,
            balancer,
            client,
            health: HealthManager::new(),
        }
    }

    pub fn pattern(&self) -> &str {
        &self.config.pattern
    }

    pub(crate) fn start_health(self: &Arc<Self>, handle: &tokio::runtime::Handle) {
        self.health.start(self, handle);
    }

    pub(crate) fn stop_health(&self) {
        self.health.stop();
    }

    pub async fn handle(self: Arc<Self>, req: Request, peer_ip: Option<IpAddr>) -> Response {
        if let Some(auth) = &self.config.basic_auth
            && !crate::auth::is_authorized(auth, req.headers())
        {
            return error::unauthorized(&auth.challenge_header());
        }
        if headers::is_upgrade_request(req.headers()) {
            if !self.config.websocket {
                return error::upgrade_required();
            }
            return upgrade::handle_upgrade(self, req, peer_ip).await;
        }
        forward::handle_normal(self, req, peer_ip).await
    }
}
