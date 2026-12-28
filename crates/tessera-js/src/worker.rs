//! Worker thread and SiteRuntime handle for a JS site.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse, SiteRuntime};
use tokio::sync::oneshot;

use crate::JsConfig;
use crate::JsError;
use crate::context::JsEngine;
use crate::response::truncate_chars;

enum JsCommand {
    Request {
        req: Box<RuntimeRequest>,
        reply: oneshot::Sender<Result<RuntimeResponse, RuntimeError>>,
    },
    Shutdown,
}

struct Inner {
    site_id: String,
    shutdown: Arc<AtomicBool>,
}

pub(crate) struct JsHandle {
    inner: Arc<Inner>,
    tx: mpsc::Sender<JsCommand>,
}

fn execute_command(engine: &mut JsEngine, command: JsCommand) -> bool {
    match command {
        JsCommand::Request { req, reply } => {
            let result = engine.handle(*req);
            let _ = reply.send(result);
            true
        }
        JsCommand::Shutdown => false,
    }
}

pub(crate) fn spawn(config: JsConfig) -> Result<Arc<dyn SiteRuntime>, JsError> {
    let site_id = config.site_id.clone();
    let (tx, rx) = mpsc::channel::<JsCommand>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), JsError>>(1);
    let thread_name = format!("tessera-js-{site_id}");
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_thread = shutdown.clone();

    std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let mut engine = match JsEngine::load(config) {
                Ok(engine) => {
                    let _ = init_tx.send(Ok(()));
                    engine
                }
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };
            loop {
                if shutdown_thread.load(Ordering::Acquire) {
                    break;
                }
                let command = match engine.next_timer_deadline() {
                    Some(due) => {
                        let now = Instant::now();
                        if due <= now {
                            engine.run_due_timers();
                            continue;
                        }
                        let wait = due.saturating_duration_since(now);
                        match rx.recv_timeout(wait) {
                            Ok(command) => Some(command),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match rx.recv() {
                        Ok(command) => Some(command),
                        Err(_) => break,
                    },
                };
                if let Some(command) = command
                    && !execute_command(&mut engine, command)
                {
                    break;
                }
            }
            drop(engine);
        })
        .map_err(|err| JsError::Io(format!("failed to spawn js worker: {err}")))?;

    match init_rx.recv() {
        Ok(Ok(())) => {
            let inner = Arc::new(Inner { site_id, shutdown });
            Ok(Arc::new(JsHandle { inner, tx }))
        }
        Ok(Err(err)) => {
            tracing::error!(
                site = %site_id,
                error = %truncate_chars(&err.to_string(), 300),
                "failed to load js runtime"
            );
            Err(err)
        }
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
            .send(JsCommand::Request {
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
        self.inner.shutdown.store(true, Ordering::Release);
        let _ = self.tx.send(JsCommand::Shutdown);
    }
}
