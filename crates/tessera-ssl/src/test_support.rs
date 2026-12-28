#[cfg(test)]
#[allow(dead_code)] // Consumed by DNS/ACME tests added in later tasks.
pub(crate) async fn spawn_http(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test HTTP listener");
    let addr = listener.local_addr().expect("test HTTP listener address");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}
