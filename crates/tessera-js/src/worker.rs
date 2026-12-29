//! Worker thread and SiteRuntime handle for a JS site.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use tessera_proxy::ProxyTable;
use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse, SiteRuntime};
use tokio::sync::oneshot;

use crate::JsConfig;
use crate::JsError;
use crate::builtins::http_client::{HttpResponseData, HttpTaskError};
use crate::context::JsEngine;
use crate::db::DbCompletion;

pub(crate) struct HttpCompletion {
    pub(crate) op_id: u64,
    pub(crate) request_id: u64,
    pub(crate) result: Result<HttpResponseData, HttpTaskError>,
}

pub(crate) enum WorkerEvent {
    Request {
        req: Box<RuntimeRequest>,
        reply: oneshot::Sender<Result<RuntimeResponse, RuntimeError>>,
    },
    HttpComplete(HttpCompletion),
    DbComplete(DbCompletion),
    StopTimers,
    Shutdown,
}

struct Inner {
    site_id: String,
    shutdown: Arc<AtomicBool>,
    timers_stopped: Arc<AtomicBool>,
}

pub(crate) struct JsHandle {
    inner: Arc<Inner>,
    tx: mpsc::Sender<WorkerEvent>,
    proxy_table: Arc<ProxyTable>,
}

impl JsHandle {
    fn request_shutdown(&self) {
        self.proxy_table.stop_health();
        self.inner.timers_stopped.store(true, Ordering::Release);
        self.inner.shutdown.store(true, Ordering::Release);
        let _ = self.tx.send(WorkerEvent::Shutdown);
    }
}

impl Drop for JsHandle {
    fn drop(&mut self) {
        // The last handle dropping must stop the worker even though the
        // HostState keeps its own event sender for async completions.
        self.request_shutdown();
    }
}

pub(crate) fn spawn(config: JsConfig) -> Result<Arc<dyn SiteRuntime>, JsError> {
    let site_id = config.site_id.clone();
    let (tx, rx) = mpsc::channel::<WorkerEvent>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<Arc<ProxyTable>, JsError>>(1);
    let thread_name = format!("tessera-js-{site_id}");
    let shutdown = Arc::new(AtomicBool::new(false));
    let timers_stopped = Arc::new(AtomicBool::new(false));
    let engine_tx = tx.clone();
    let engine_shutdown = shutdown.clone();
    let engine_timers_stopped = timers_stopped.clone();

    std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let engine = match JsEngine::load(
                config,
                engine_tx,
                engine_shutdown,
                engine_timers_stopped,
            ) {
                Ok(mut engine) => {
                    let proxy_table = engine.take_proxy_table();
                    let _ = init_tx.send(Ok(proxy_table));
                    engine
                }
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };
            engine.run(rx);
        })
        .map_err(|err| JsError::Io(format!("failed to spawn js worker: {err}")))?;

    match init_rx.recv() {
        Ok(Ok(proxy_table)) => {
            let inner = Arc::new(Inner {
                site_id,
                shutdown,
                timers_stopped,
            });
            Ok(Arc::new(JsHandle {
                inner,
                tx,
                proxy_table,
            }))
        }
        Ok(Err(err)) => Err(err),
        Err(_) => Err(JsError::Runtime(
            "js worker exited during initialization".to_string(),
        )),
    }
}

#[async_trait::async_trait]
impl SiteRuntime for JsHandle {
    async fn handle(&self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return Err(RuntimeError::Unavailable(format!(
                "js runtime for site {} is shut down",
                self.inner.site_id
            )));
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(WorkerEvent::Request {
                req: Box::new(req),
                reply: reply_tx,
            })
            .map_err(|_| RuntimeError::Unavailable("js worker is not running".to_string()))?;
        match reply_rx.await {
            Ok(result) => result,
            Err(_) => Err(RuntimeError::Unavailable(
                "js worker stopped before replying".to_string(),
            )),
        }
    }

    fn shutdown(&self) {
        self.request_shutdown();
    }

    fn proxy_table(&self) -> Option<Arc<ProxyTable>> {
        Some(self.proxy_table.clone())
    }

    fn start_background(&self, handle: &tokio::runtime::Handle) {
        self.proxy_table.start_health(handle);
    }

    fn stop_background(&self) {
        self.proxy_table.stop_health();
        self.inner.timers_stopped.store(true, Ordering::Release);
        let _ = self.tx.send(WorkerEvent::StopTimers);
    }
}
