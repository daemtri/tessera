//! WebSocket / HTTP Upgrade forwarding.

use std::collections::HashSet;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, Uri, Version, header};
use axum::response::Response;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;

use crate::body::{limit_body, stream_response};
use crate::config::UpstreamConfig;
use crate::error::{
    default_error_response, error_response, log_proxy_failure, payload_too_large,
};
use crate::forward::{content_length, raw_client_host};
use crate::headers::{
    build_request_headers, build_response_headers, build_upgrade_response_headers,
};
use crate::path::{decode_and_validate_path, encode_path, rewrite_path, rewrite_query};
use crate::route::ProxyRoute;

enum UpgradeStream {
    Plain(TcpStream),
    Tls(tokio_rustls::client::TlsStream<TcpStream>),
}

impl AsyncRead for UpgradeStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UpgradeStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

type UpgradeSender = http1::SendRequest<Body>;
type UpgradeConnection = http1::Connection<TokioIo<UpgradeStream>, Body>;

async fn connect_upstream(
    route: &ProxyRoute,
    upstream: &UpstreamConfig,
) -> Result<(UpgradeSender, JoinHandle<()>), &'static str> {
    let host = upstream
        .url
        .host_str()
        .ok_or("connect failed")?
        .to_string();
    let port = upstream
        .url
        .port_or_known_default()
        .ok_or("connect failed")?;
    let https = upstream.url.scheme() == "https";
    let tls_config = route.config.tls.h1_config();
    let server_name = route.config.tls.server_name.clone();

    let connect = async move {
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|_| ())?;
        let _ = tcp.set_nodelay(true);
        let stream = if https {
            let name = match server_name {
                Some(name) => name,
                None => ServerName::try_from(host).map_err(|_| ())?,
            };
            let connector = TlsConnector::from(tls_config);
            UpgradeStream::Tls(connector.connect(name, tcp).await.map_err(|_| ())?)
        } else {
            UpgradeStream::Plain(tcp)
        };
        let io = TokioIo::new(stream);
        let (sender, conn): (UpgradeSender, UpgradeConnection) =
            http1::Builder::new()
                .handshake(io)
                .await
                .map_err(|_| ())?;
        Ok::<_, ()>((sender, conn))
    };

    let (sender, conn) =
        match tokio::time::timeout(route.config.timeouts.connect, connect).await {
            Err(_) => return Err("timeout"),
            Ok(Err(_)) => return Err("connect failed"),
            Ok(Ok(pair)) => pair,
        };
    let task = tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    Ok((sender, task))
}

pub(crate) async fn handle_upgrade(
    route: Arc<ProxyRoute>,
    mut req: Request,
    peer_ip: Option<IpAddr>,
) -> Response {
    let client_upgrade = hyper::upgrade::on(&mut req);
    let (parts, body) = req.into_parts();
    let Some(decoded_path) = decode_and_validate_path(parts.uri.path()) else {
        return error_response(&route.config.error_response);
    };
    let client_host = raw_client_host(&parts.headers, &parts.uri);
    if let Some(length) = content_length(&parts.headers)
        && length > route.config.max_body_bytes
    {
        return payload_too_large();
    }
    let client_protocol = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let Some(guard) = route.balancer.pick(&HashSet::new()) else {
        log_proxy_failure(
            &route.site_id,
            &route.config.pattern,
            None,
            parts.method.as_str(),
            &decoded_path,
            "no upstream",
        );
        return default_error_response(&route.config);
    };
    let upstream_cfg = guard.upstream().cfg.clone();
    let upstream_log = upstream_cfg.url.as_str().to_string();
    let path = rewrite_path(&decoded_path, &route.config.rewrite, &upstream_cfg.base_path);
    let query = rewrite_query(parts.uri.query(), &route.config.rewrite.query);
    let target = if query.is_empty() {
        encode_path(&path)
    } else {
        format!("{}?{query}", encode_path(&path))
    };
    let Ok(uri) = target.parse::<Uri>() else {
        log_proxy_failure(
            &route.site_id,
            &route.config.pattern,
            Some(&upstream_log),
            parts.method.as_str(),
            &decoded_path,
            "invalid upstream uri",
        );
        return default_error_response(&route.config);
    };
    let headers = build_request_headers(
        &parts.headers,
        &route.config,
        &upstream_cfg,
        &client_host,
        peer_ip,
        true,
    );
    let (limited_body, limit_state) = limit_body(body, route.config.max_body_bytes);
    let (mut sender, conn_task) = match connect_upstream(&route, &upstream_cfg).await {
        Ok(value) => value,
        Err(summary) => {
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                summary,
            );
            return default_error_response(&route.config);
        }
    };
    let mut out_req = Request::new(limited_body);
    *out_req.method_mut() = parts.method.clone();
    *out_req.uri_mut() = uri;
    *out_req.version_mut() = Version::HTTP_11;
    *out_req.headers_mut() = headers;

    let result = tokio::time::timeout(
        route.config.timeouts.response,
        sender.send_request(out_req),
    )
    .await;
    let mut response = match result {
        Err(_) => {
            conn_task.abort();
            if limit_state.exceeded() {
                return payload_too_large();
            }
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "timeout",
            );
            return default_error_response(&route.config);
        }
        Ok(Err(_)) => {
            conn_task.abort();
            if limit_state.exceeded() {
                return payload_too_large();
            }
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "transport error",
            );
            return default_error_response(&route.config);
        }
        Ok(Ok(response)) => response,
    };

    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let upstream_protocol = response
            .headers()
            .get(header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .unwrap_or("");
        if upstream_protocol.is_empty()
            || !upstream_protocol.eq_ignore_ascii_case(&client_protocol)
        {
            conn_task.abort();
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "upgrade mismatch",
            );
            return default_error_response(&route.config);
        }
        let response_headers =
            build_upgrade_response_headers(response.headers(), &route.config.response_headers);
        let upstream_upgrade = hyper::upgrade::on(&mut response);
        let route_for_task = route.clone();
        tokio::spawn(async move {
            let _guard = guard;
            let _route = route_for_task;
            let result = tokio::try_join!(client_upgrade, upstream_upgrade);
            match result {
                Ok((client, upstream)) => {
                    let mut client = TokioIo::new(client);
                    let mut upstream = TokioIo::new(upstream);
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    drop(conn_task);
                }
                Err(_) => {
                    conn_task.abort();
                }
            }
        });
        let mut out = Response::new(Body::empty());
        *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        *out.headers_mut() = response_headers;
        return out;
    }

    let status = response.status();
    let response_headers =
        build_response_headers(response.headers(), &route.config.response_headers);
    let body = stream_response(
        response.into_body(),
        route.config.timeouts.idle,
        route.config.streaming.flush_interval_ms,
        guard,
        route.clone(),
    );
    drop(conn_task);
    let mut out = Response::new(body);
    *out.status_mut() = status;
    *out.headers_mut() = response_headers;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::ProxyTableBuilder;
    use axum::http::Method;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    async fn spawn_raw_upstream(
        response: &'static [u8],
        closed_tx: Option<oneshot::Sender<()>>,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    return;
                }
                buffer.extend_from_slice(&chunk[..n]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            stream.write_all(response).await.unwrap();
            let mut sink = [0u8; 64];
            while let Ok(n) = stream.read(&mut sink).await {
                if n == 0 {
                    break;
                }
            }
            if let Some(tx) = closed_tx {
                let _ = tx.send(());
            }
        });
        addr
    }

    fn upgrade_request() -> Request {
        Request::builder()
            .method("GET")
            .uri("/ws/x")
            .header("host", "test.local")
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn mismatched_101_closes_upstream_and_releases_inflight() {
        let (closed_tx, closed_rx) = oneshot::channel();
        let upstream = spawn_raw_upstream(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: other\r\nConnection: Upgrade\r\n\r\n",
            Some(closed_tx),
        )
        .await;
        let mut builder = ProxyTableBuilder::new("site");
        builder
            .register(
                "/ws",
                json!({"upstreams": [format!("http://{upstream}")]}),
            )
            .unwrap();
        let table = builder.finish();
        let route = table.match_request(&Method::GET, "/ws/x").unwrap();
        let response = route.clone().handle(upgrade_request(), None).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(route.balancer.upstreams()[0].inflight(), 0);
        tokio::time::timeout(Duration::from_secs(1), closed_rx)
            .await
            .expect("upstream was not closed on upgrade mismatch")
            .expect("closed signal");
    }

    #[tokio::test]
    async fn upgrade_connect_failure_returns_error_response_and_releases_inflight() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut builder = ProxyTableBuilder::new("site");
        builder
            .register(
                "/ws",
                json!({"upstreams": [format!("http://{addr}")]}),
            )
            .unwrap();
        let table = builder.finish();
        let route = table.match_request(&Method::GET, "/ws/x").unwrap();
        let response = route.clone().handle(upgrade_request(), None).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(route.balancer.upstreams()[0].inflight(), 0);
    }
}
