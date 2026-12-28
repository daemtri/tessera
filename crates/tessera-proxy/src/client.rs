//! Hyper HTTP client construction for proxy routes.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use http::{Request, Response, Uri};
use hyper::body::Incoming;
use hyper_rustls::{FixedServerNameResolver, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::connect::{Connection, HttpConnector};
use hyper_util::client::legacy::{Client, Error as ClientError};
use hyper_util::rt::{TokioExecutor, TokioTimer};
use tower::Service;

use crate::config::ProxyConfig;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub(crate) struct TimeoutConnector<C> {
    inner: C,
    timeout: Duration,
}

impl<C> Service<Uri> for TimeoutConnector<C>
where
    C: Service<Uri> + Clone + Send + 'static,
    C::Response: Connection + Send + 'static,
    C::Future: Send + 'static,
    C::Error: Into<BoxError>,
{
    type Response = C::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, req: Uri) -> Self::Future {
        let future = self.inner.call(req);
        let timeout = self.timeout;
        Box::pin(async move {
            match tokio::time::timeout(timeout, future).await {
                Ok(result) => result.map_err(Into::into),
                Err(_) => {
                    let err: BoxError = Box::new(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "upstream connect timeout",
                    ));
                    Err(err)
                }
            }
        })
    }
}

type ProxyHttpClient = Client<TimeoutConnector<HttpsConnector<HttpConnector>>, Body>;

pub(crate) struct ProxyClient {
    client: ProxyHttpClient,
}

impl ProxyClient {
    pub(crate) fn new(cfg: &ProxyConfig) -> Self {
        let mut http = HttpConnector::new();
        http.enforce_http(false);
        http.set_connect_timeout(Some(cfg.timeouts.connect));
        let mut builder = HttpsConnectorBuilder::new()
            .with_tls_config((*cfg.tls.client_config).clone())
            .https_or_http();
        if let Some(server_name) = cfg.tls.server_name.clone() {
            builder = builder.with_server_name_resolver(FixedServerNameResolver::new(server_name));
        }
        let https = builder
            .enable_http1()
            .enable_http2()
            .wrap_connector(http);
        let connector = TimeoutConnector {
            inner: https,
            timeout: cfg.timeouts.connect,
        };
        let client: ProxyHttpClient = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(Some(cfg.timeouts.idle))
            .build(connector);
        Self { client }
    }

    pub(crate) async fn send(
        &self,
        req: Request<Body>,
    ) -> Result<Response<Incoming>, ClientError> {
        self.client.request(req).await
    }
}
