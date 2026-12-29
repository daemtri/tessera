//! Shared Wasmtime engine, worker thread and HTTP request/response bridging.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use http::{HeaderValue, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse, SiteRuntime};
use tokio::sync::oneshot;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Linker, Resource};
use wasmtime::{Config, Engine, Store, UpdateDeadline};
use wasmtime_wasi::p2 as wasi_p2;
use wasmtime_wasi_http::WasiHttpView as _;
use wasmtime_wasi_http::p2::bindings::Proxy;
use wasmtime_wasi_http::p2::bindings::ProxyPre;
use wasmtime_wasi_http::p2::bindings::http::types::Scheme;
use wasmtime_wasi_http::p2::body::HyperOutgoingBody;

use crate::scheduler::{self, SchedulerExport};
use crate::shared_kv::{SharedKvHost, SiteKv};
use crate::wasi::{
    HostState, ResolvedMount, build_host_state, config_view, database_view, keyvalue_view,
    resolve_mounts, shared_kv_view,
};
use crate::{WasmConfig, WasmError};
use tessera_db::DatabaseManager;
use tokio_util::sync::CancellationToken;

const EPOCH_TICK: Duration = Duration::from_millis(10);
const INCOMING_HANDLER_INTERFACE: &str = "wasi:http/incoming-handler@";

static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();

fn shared_engine() -> Result<Engine, WasmError> {
    let initialized = ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|err| format!("{err:#}"))?;
        let ticker = engine.clone();
        std::thread::Builder::new()
            .name("tessera-wasm-epoch".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(EPOCH_TICK);
                    ticker.increment_epoch();
                }
            })
            .map_err(|err| format!("failed to spawn epoch ticker: {err}"))?;
        Ok(engine)
    });
    initialized
        .clone()
        .map_err(|err| WasmError::Compile(format!("failed to create wasmtime engine: {err}")))
}

/// Error raised by the store epoch callback when a request deadline expires.
#[derive(Debug)]
struct TimeoutError;

impl std::fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wasm request timed out")
    }
}

impl std::error::Error for TimeoutError {}

/// Initial fuel per store/call: an explicit `[wasm] fuel` value is enforced;
/// when unset there is no practical fuel cap (execution remains bounded by
/// `runtime_timeout` via epoch interruption).
fn initial_fuel(config: &WasmConfig) -> u64 {
    config.wasm.fuel.unwrap_or(u64::MAX)
}

fn configure_store(
    store: &mut Store<HostState>,
    config: &WasmConfig,
    deadline: Instant,
) -> Result<(), wasmtime::Error> {
    store.set_fuel(initial_fuel(config))?;
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_| {
        if Instant::now() >= deadline {
            Err(TimeoutError.into())
        } else {
            Ok(UpdateDeadline::Continue(1))
        }
    });
    Ok(())
}

fn is_core_module(bytes: &[u8]) -> bool {
    if bytes.len() >= 8 && &bytes[0..4] == b"\0asm" {
        return bytes[4..8] == [0x01, 0x00, 0x00, 0x00];
    }
    let text = String::from_utf8_lossy(bytes);
    text.trim_start().starts_with("(module")
}

fn missing_export(message: impl Into<String>) -> WasmError {
    WasmError::MissingExport(message.into())
}

fn is_incoming_handler_export(name: &str) -> bool {
    let Some(version) = name.strip_prefix(INCOMING_HANDLER_INTERFACE) else {
        return false;
    };
    let mut parts = version.split('.');
    if parts.next() != Some("0") || parts.next() != Some("2") {
        return false;
    }
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none() && !patch.is_empty() && patch.bytes().all(|b| b.is_ascii_digit())
}

fn find_incoming_handler(component: &Component, engine: &Engine) -> Option<ComponentItem> {
    component
        .component_type()
        .exports(engine)
        .find(|(name, _)| is_incoming_handler_export(name))
        .map(|(_, export)| export.ty)
}

fn project_handle(
    component: &Component,
    engine: &Engine,
) -> Result<wasmtime::component::types::ComponentFunc, WasmError> {
    let Some(item) = find_incoming_handler(component, engine) else {
        return Err(missing_export(
            "component does not export wasi:http/incoming-handler@0.2.<numeric>",
        ));
    };
    let ComponentItem::ComponentInstance(instance) = item else {
        return Err(missing_export(
            "wasi:http/incoming-handler export is not an interface instance",
        ));
    };
    match instance.get_export(engine, "handle") {
        Some(export) => match export.ty {
            ComponentItem::ComponentFunc(func) => Ok(func),
            _ => Err(missing_export(
                "wasi:http/incoming-handler export has a non-function `handle`",
            )),
        },
        None => Err(missing_export(
            "wasi:http/incoming-handler export is missing callable `handle`",
        )),
    }
}

fn build_linker(engine: &Engine) -> Result<Linker<HostState>, WasmError> {
    let mut linker = Linker::new(engine);
    wasi_p2::add_to_linker_async(&mut linker)
        .map_err(|err| WasmError::Load(format!("failed to add WASI imports: {err:#}")))?;
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
        .map_err(|err| WasmError::Load(format!("failed to add WASI HTTP imports: {err:#}")))?;
    wasmtime_wasi_config::add_to_linker(&mut linker, config_view)
        .map_err(|err| WasmError::Load(format!("failed to add WASI config imports: {err:#}")))?;
    wasmtime_wasi_keyvalue::add_to_linker(&mut linker, keyvalue_view).map_err(|err| {
        WasmError::Load(format!("failed to add WASI keyvalue imports: {err:#}"))
    })?;
    crate::database::add_to_linker(&mut linker, database_view)
        .map_err(|err| WasmError::Load(format!("failed to add database imports: {err:#}")))?;
    crate::shared_kv::add_to_linker(&mut linker, shared_kv_view)
        .map_err(|err| WasmError::Load(format!("failed to add shared-kv imports: {err:#}")))?;
    Ok(linker)
}

fn validate_exports(
    component: &Component,
    engine: &Engine,
    require_scheduler: bool,
) -> Result<(), WasmError> {
    let linker = build_linker(engine)?;
    let instance_pre = linker
        .instantiate_pre(component)
        .map_err(|err| WasmError::Load(format!("component imports cannot be linked: {err:#}")))?;
    // Validate the optional scheduler export first so malformed tick
    // signatures are reported directly.
    let has_scheduler = scheduler::validate_scheduler_export(&instance_pre, component, engine)?;
    if require_scheduler && !has_scheduler {
        return Err(missing_export(
            "component must export tessera:scheduler/handler@0.1.0 with tick(now-ms: u64) when wasm.schedule_interval is configured",
        ));
    }
    let handle = project_handle(component, engine)?;
    let pre = ProxyPre::<HostState>::new(instance_pre).map_err(|err| {
        missing_export(format!(
            "component does not satisfy wasi:http/proxy ABI: {err:#}"
        ))
    })?;
    // Type-check the exported `handle` against the exact signature the host
    // bindings expect, so offline `check` agrees with instantiation.
    use wasmtime_wasi_http::p2::bindings::exports::wasi::http::incoming_handler::{
        IncomingRequest, ResponseOutparam,
    };
    handle
        .typecheck::<(Resource<IncomingRequest>, Resource<ResponseOutparam>), ()>(
            &pre.instance_pre().instance_type(),
        )
        .map_err(|err| {
            missing_export(format!(
                "wasi:http/incoming-handler::handle has an incompatible signature: {err:#}"
            ))
        })?;
    Ok(())
}

fn compile_and_validate(
    engine: &Engine,
    bytes: &[u8],
    require_scheduler: bool,
) -> Result<Component, WasmError> {
    if is_core_module(bytes) {
        return Err(missing_export(
            "core WebAssembly module is not a component; expected a component exporting wasi:http/incoming-handler@0.2.x",
        ));
    }
    let component =
        Component::new(engine, bytes).map_err(|err| WasmError::Compile(format!("{err:#}")))?;
    validate_exports(&component, engine, require_scheduler)?;
    Ok(component)
}

pub(crate) fn check_component(path: &Path, require_scheduler: bool) -> Result<(), WasmError> {
    let engine = shared_engine()?;
    let bytes = std::fs::read(path)
        .map_err(|err| WasmError::Io(format!("failed to read {}: {err}", path.display())))?;
    compile_and_validate(&engine, &bytes, require_scheduler)?;
    Ok(())
}

struct HostPre {
    proxy_pre: ProxyPre<HostState>,
    has_scheduler: bool,
}

fn build_pre(engine: &Engine, component: &Component) -> Result<HostPre, WasmError> {
    let linker = build_linker(engine)?;
    let instance_pre = linker
        .instantiate_pre(component)
        .map_err(|err| WasmError::Load(format!("failed to pre-instantiate component: {err:#}")))?;
    let has_scheduler = scheduler::validate_scheduler_export(&instance_pre, component, engine)?;
    let proxy_pre = ProxyPre::new(instance_pre)
        .map_err(|err| WasmError::MissingExport(format!("invalid wasi:http component: {err:#}")))?;
    Ok(HostPre {
        proxy_pre,
        has_scheduler,
    })
}

struct Loaded {
    store: Store<HostState>,
    proxy: Proxy,
    scheduler: Option<SchedulerExport>,
}

async fn instantiate(
    engine: &Engine,
    pre: &HostPre,
    config: &WasmConfig,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) -> Result<Loaded, String> {
    let state = build_host_state(
        config,
        mounts,
        resources.databases.clone(),
        resources.shared_kv.clone(),
    )
    .map_err(|err| err.to_string())?;
    let mut store = Store::new(engine, state);
    store.limiter(|state| &mut state.limits);
    let deadline = Instant::now() + config.runtime_timeout;
    configure_store(&mut store, config, deadline).map_err(|err| format!("{err:#}"))?;
    let instance = pre
        .proxy_pre
        .instance_pre()
        .instantiate_async(&mut store)
        .await
        .map_err(|err| format!("{err:#}"))?;
    let proxy = Proxy::new(&mut store, &instance).map_err(|err| format!("{err:#}"))?;
    let scheduler = if pre.has_scheduler {
        Some(SchedulerExport::new(&mut store, &instance).map_err(|err| format!("{err:#}"))?)
    } else {
        None
    };
    Ok(Loaded {
        store,
        proxy,
        scheduler,
    })
}

async fn instantiate_with_timeout(
    engine: &Engine,
    pre: &HostPre,
    config: &WasmConfig,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) -> Result<Loaded, String> {
    match tokio::time::timeout(
        config.runtime_timeout,
        instantiate(engine, pre, config, mounts, resources),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err("component instantiation timed out".into()),
    }
}

struct RequestFailure {
    message: String,
    timeout: bool,
}

impl RequestFailure {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            timeout: false,
        }
    }

    fn timed_out() -> Self {
        Self {
            message: "wasm request timed out".into(),
            timeout: true,
        }
    }
}

fn map_call_error(err: wasmtime::Error, deadline: Instant) -> RequestFailure {
    if err.downcast_ref::<TimeoutError>().is_some() {
        return RequestFailure::timed_out();
    }
    if Instant::now() >= deadline
        && err
            .to_string()
            .to_ascii_lowercase()
            .contains("epoch deadline")
    {
        return RequestFailure::timed_out();
    }
    RequestFailure::failed(format!("{err:#}"))
}

fn build_request(
    req: RuntimeRequest,
    max_body: usize,
) -> Result<Request<http_body_util::Full<Bytes>>, RequestFailure> {
    if req.body.len() > max_body {
        return Err(RequestFailure::failed(format!(
            "request body exceeds limit of {max_body} bytes"
        )));
    }
    let mut builder = Request::builder().method(req.method).uri(req.uri);
    let headers = builder.headers_mut().unwrap();
    for (name, value) in req.headers.iter() {
        headers.append(name, value.clone());
    }
    if !headers.contains_key(header::HOST)
        && !req.host.is_empty()
        && let Ok(value) = HeaderValue::from_str(&req.host)
    {
        headers.insert(header::HOST, value);
    }
    builder
        .body(http_body_util::Full::new(req.body))
        .map_err(|err| RequestFailure::failed(format!("invalid request: {err}")))
}

struct RequestCancelGuard {
    token: Option<CancellationToken>,
}

impl RequestCancelGuard {
    fn new(token: CancellationToken) -> Self {
        Self { token: Some(token) }
    }

    fn disarm(&mut self) {
        self.token.take();
    }
}

impl Drop for RequestCancelGuard {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            token.cancel();
        }
    }
}

async fn handle_request(
    loaded: &mut Loaded,
    req: RuntimeRequest,
    config: &WasmConfig,
) -> Result<RuntimeResponse, RequestFailure> {
    let deadline = Instant::now() + config.runtime_timeout;
    loaded.store.data_mut().reset_stdio();
    let request_cancel = loaded.store.data_mut().begin_request();
    let mut cancel_guard = RequestCancelGuard::new(request_cancel);
    configure_store(&mut loaded.store, config, deadline)
        .map_err(|err| RequestFailure::failed(format!("failed to configure store: {err:#}")))?;
    let hyper_req = build_request(req, config.max_request_body)?;
    let (tx, mut rx) = oneshot::channel();
    let incoming = loaded
        .store
        .data_mut()
        .http()
        .new_incoming_request(Scheme::Http, hyper_req)
        .map_err(|err| {
            RequestFailure::failed(format!("failed to build incoming request: {err:#}"))
        })?;
    let out = loaded
        .store
        .data_mut()
        .http()
        .new_response_outparam(tx)
        .map_err(|err| {
            RequestFailure::failed(format!("failed to build response outparam: {err:#}"))
        })?;

    let handler = loaded.proxy.wasi_http_incoming_handler();
    let call = handler.call_handle(&mut loaded.store, incoming, out);
    tokio::pin!(call);

    let mut response: Option<http::Response<HyperOutgoingBody>> = None;
    let mut call_done = false;
    let mut call_result: Option<wasmtime::Result<()>> = None;

    while response.is_none() && !call_done {
        tokio::select! {
            result = &mut rx => {
                match result {
                    Ok(Ok(resp)) => response = Some(resp),
                    Ok(Err(code)) => {
                        return Err(RequestFailure::failed(format!(
                            "guest set an HTTP error response: {code:?}"
                        )));
                    }
                    Err(_) => {
                        return Err(RequestFailure::failed(
                            "guest did not call response-outparam::set",
                        ));
                    }
                }
            }
            result = &mut call, if !call_done => {
                call_done = true;
                call_result = Some(result);
            }
        }
    }

    if call_done {
        let result = call_result.take().expect("call result recorded");
        if let Err(err) = result {
            return Err(map_call_error(err, deadline));
        }
        if response.is_none() {
            match rx.try_recv() {
                Ok(Ok(resp)) => response = Some(resp),
                Ok(Err(code)) => {
                    return Err(RequestFailure::failed(format!(
                        "guest set an HTTP error response: {code:?}"
                    )));
                }
                Err(_) => {
                    return Err(RequestFailure::failed(
                        "guest returned without setting a response",
                    ));
                }
            }
        }
    }

    let response = response.expect("response obtained");
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = response.into_body();
    let mut collected = BytesMut::new();
    let mut body_done = false;

    loop {
        if call_done && body_done {
            break;
        }
        tokio::select! {
            result = &mut call, if !call_done => {
                call_done = true;
                if let Err(err) = result {
                    return Err(map_call_error(err, deadline));
                }
            }
            frame = body.frame(), if !body_done => {
                match frame {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            if collected.len().saturating_add(data.len()) > config.max_response_body {
                                return Err(RequestFailure::failed(format!(
                                    "response body exceeds limit of {} bytes",
                                    config.max_response_body
                                )));
                            }
                            collected.extend_from_slice(&data);
                        }
                    }
                    Some(Err(err)) => {
                        return Err(RequestFailure::failed(format!(
                            "failed to read response body: {err}"
                        )));
                    }
                    None => body_done = true,
                }
            }
        }
    }

    cancel_guard.disarm();
    Ok(RuntimeResponse {
        status: StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::OK),
        headers,
        body: collected.freeze(),
    })
}

enum Command {
    Request {
        req: Box<RuntimeRequest>,
        reply: oneshot::Sender<Result<RuntimeResponse, RuntimeError>>,
    },
    Shutdown,
}

struct Inner {
    site_id: String,
    shutdown: Arc<AtomicBool>,
    ticks_enabled: Arc<AtomicBool>,
}

/// Owns the site database Tokio runtime and makes sure it is never dropped
/// from inside an async Tokio context (which would panic).
struct DbRuntimeGuard {
    runtime: Option<tokio::runtime::Runtime>,
}

impl DbRuntimeGuard {
    fn new(runtime: tokio::runtime::Runtime) -> Self {
        Self {
            runtime: Some(runtime),
        }
    }
}

impl Drop for DbRuntimeGuard {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::spawn(move || drop(runtime));
        } else {
            drop(runtime);
        }
    }
}

struct SharedDatabases {
    manager: Arc<DatabaseManager>,
    _runtime: DbRuntimeGuard,
}

impl SharedDatabases {
    fn manager(&self) -> Arc<DatabaseManager> {
        self.manager.clone()
    }
}

struct SharedSite {
    config: Arc<WasmConfig>,
    component: Arc<Component>,
    mounts: Arc<Vec<ResolvedMount>>,
    databases: Arc<SharedDatabases>,
    site_kv: Arc<SiteKv>,
}

struct InstanceResources {
    databases: Arc<DatabaseManager>,
    shared_kv: Arc<SiteKv>,
}

struct WorkerPool {
    senders: Vec<mpsc::Sender<Command>>,
    next: AtomicUsize,
}

impl WorkerPool {
    fn dispatch(
        &self,
        req: RuntimeRequest,
    ) -> Result<oneshot::Receiver<Result<RuntimeResponse, RuntimeError>>, RuntimeError> {
        let index = self.next.fetch_add(1, Ordering::Relaxed) % self.senders.len();
        let (reply_tx, reply_rx) = oneshot::channel();
        self.senders[index]
            .send(Command::Request {
                req: Box::new(req),
                reply: reply_tx,
            })
            .map_err(|_| RuntimeError::Unavailable("wasm worker is not running".to_string()))?;
        Ok(reply_rx)
    }
}

enum SchedulerCommand {
    Shutdown,
}

struct WasmHandle {
    inner: Arc<Inner>,
    pool: WorkerPool,
    scheduler: Option<mpsc::Sender<SchedulerCommand>>,
}

pub(crate) fn spawn(config: WasmConfig) -> Result<Arc<dyn SiteRuntime>, WasmError> {
    let site_id = config.site_id.clone();
    let engine = shared_engine()?;
    let path = config.site_dir.join("index.wasm");
    let bytes = std::fs::read(&path).map_err(|err| {
        WasmError::Io(format!("failed to read {}: {err}", path.display()))
    })?;
    let component = Arc::new(compile_and_validate(
        &engine,
        &bytes,
        config.wasm.schedule_interval.is_some(),
    )?);
    let mounts = Arc::new(resolve_mounts(&config)?);
    let db_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .thread_name(format!("tessera-wasm-db-{site_id}"))
        .build()
        .map_err(|err| {
            WasmError::Runtime(format!("failed to create wasm database runtime: {err}"))
        })?;
    let manager = Arc::new(DatabaseManager::new(
        config.site_id.clone(),
        config.databases.clone(),
        db_runtime.handle().clone(),
    ));
    let databases = Arc::new(SharedDatabases {
        manager,
        _runtime: DbRuntimeGuard::new(db_runtime),
    });
    let shared_kv_host = config
        .shared_kv_host
        .clone()
        .unwrap_or_else(|| Arc::new(SharedKvHost::new()));
    let site_kv_config = config.wasm.shared_kv.clone().unwrap_or_default();
    let site_kv = shared_kv_host.site(&site_id, site_kv_config);
    let worker_count = config.wasm.workers.max(1);
    let allow_ticks = worker_count == 1;
    let shared = Arc::new(SharedSite {
        config: Arc::new(config),
        component,
        mounts,
        databases,
        site_kv,
    });
    let shutdown = Arc::new(AtomicBool::new(false));
    let ticks_enabled = Arc::new(AtomicBool::new(true));

    let dedicated_scheduler = worker_count > 1 && shared.config.wasm.schedule_interval.is_some();

    let mut senders = Vec::with_capacity(worker_count);
    let mut handles = Vec::with_capacity(worker_count);
    let mut init_rxs = Vec::with_capacity(worker_count);
    for index in 0..worker_count {
        let (tx, rx) = mpsc::channel::<Command>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), WasmError>>(1);
        let thread_name = if worker_count == 1 {
            format!("tessera-wasm-{site_id}")
        } else {
            format!("tessera-wasm-{site_id}-{index}")
        };
        let shared_for_worker = Arc::clone(&shared);
        let ticks_for_worker = Arc::clone(&ticks_enabled);
        match std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                run_worker(
                    shared_for_worker,
                    index,
                    rx,
                    init_tx,
                    ticks_for_worker,
                    allow_ticks,
                )
            }) {
            Ok(handle) => {
                senders.push(tx);
                handles.push(handle);
                init_rxs.push(init_rx);
            }
            Err(err) => {
                for sender in &senders {
                    let _ = sender.send(Command::Shutdown);
                }
                for handle in handles {
                    let _ = handle.join();
                }
                return Err(WasmError::Runtime(format!(
                    "failed to spawn wasm worker: {err}"
                )));
            }
        }
    }

    let mut first_error: Option<WasmError> = None;
    for init_rx in init_rxs {
        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
            Err(_) => {
                if first_error.is_none() {
                    first_error = Some(WasmError::Runtime(
                        "wasm worker exited during initialization".to_string(),
                    ));
                }
            }
        }
    }
    if let Some(err) = first_error {
        for sender in &senders {
            let _ = sender.send(Command::Shutdown);
        }
        for handle in handles {
            let _ = handle.join();
        }
        return Err(err);
    }

    // Start the scheduler only after every HTTP worker has initialized so a
    // failed spawn can never leave background tick side effects behind.
    let mut scheduler_sender: Option<mpsc::Sender<SchedulerCommand>> = None;
    if dedicated_scheduler {
        let (tx, rx) = mpsc::channel::<SchedulerCommand>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), WasmError>>(1);
        let shared_for_scheduler = Arc::clone(&shared);
        let ticks_for_scheduler = Arc::clone(&ticks_enabled);
        let handle = match std::thread::Builder::new()
            .name(format!("tessera-wasm-sched-{site_id}"))
            .spawn(move || {
                run_scheduler_worker(
                    shared_for_scheduler,
                    rx,
                    init_tx,
                    ticks_for_scheduler,
                )
            }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                for sender in &senders {
                    let _ = sender.send(Command::Shutdown);
                }
                for handle in handles {
                    let _ = handle.join();
                }
                return Err(WasmError::Runtime(format!(
                    "failed to spawn wasm scheduler worker: {err}"
                )));
            }
        };
        let init_result = init_rx.recv();
        match init_result {
            Ok(Ok(())) => {
                scheduler_sender = Some(tx);
            }
            Ok(Err(err)) => {
                for sender in &senders {
                    let _ = sender.send(Command::Shutdown);
                }
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
                for handle in handles {
                    let _ = handle.join();
                }
                return Err(err);
            }
            Err(_) => {
                for sender in &senders {
                    let _ = sender.send(Command::Shutdown);
                }
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
                for handle in handles {
                    let _ = handle.join();
                }
                return Err(WasmError::Runtime(
                    "wasm scheduler worker exited during initialization".to_string(),
                ));
            }
        }
    }

    Ok(Arc::new(WasmHandle {
        inner: Arc::new(Inner {
            site_id,
            shutdown,
            ticks_enabled,
        }),
        pool: WorkerPool {
            senders,
            next: AtomicUsize::new(0),
        },
        scheduler: scheduler_sender,
    }))
}

#[cfg(debug_assertions)]
fn apply_worker_test_hook(shared: &SharedSite, index: usize) -> Result<(), WasmError> {
    let site_dir = &shared.config.site_dir;
    if let Ok(raw) =
        std::fs::read_to_string(site_dir.join(format!("__test_delay_worker_{index}.ms")))
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    if site_dir.join(format!("__test_fail_worker_{index}")).exists() {
        return Err(WasmError::Load("injected worker init failure".to_string()));
    }
    Ok(())
}

#[cfg(not(debug_assertions))]
fn apply_worker_test_hook(_shared: &SharedSite, _index: usize) -> Result<(), WasmError> {
    Ok(())
}

fn catch_worker_panic<T>(operation: impl FnOnce() -> T) -> Result<T, ()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)).map_err(|_| ())
}

fn process_request_guarded(
    rt: &tokio::runtime::Runtime,
    loaded: &mut Option<Loaded>,
    req: RuntimeRequest,
    config: &WasmConfig,
    engine: &Engine,
    pre: &HostPre,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) -> Result<RuntimeResponse, RuntimeError> {
    match catch_worker_panic(|| {
        #[cfg(debug_assertions)]
        if config.site_id == "wasm" && req.uri.path() == "/__test_host_panic" {
            panic!("injected host request panic");
        }
        process_request(rt, loaded, req, config, engine, pre, mounts, resources)
    }) {
        Ok(result) => result,
        Err(()) => {
            *loaded = None;
            tracing::error!(site = %config.site_id, kind = "panic", "wasm request failed");
            Err(RuntimeError::Failed("wasm worker panicked".to_string()))
        }
    }
}

fn process_tick_guarded(
    rt: &tokio::runtime::Runtime,
    loaded: &mut Option<Loaded>,
    config: &WasmConfig,
    engine: &Engine,
    pre: &HostPre,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) {
    if catch_worker_panic(|| process_tick(rt, loaded, config, engine, pre, mounts, resources))
        .is_err()
    {
        *loaded = None;
        tracing::error!(site = %config.site_id, kind = "panic", "wasm scheduled tick failed");
    }
}

fn run_worker(
    shared: Arc<SharedSite>,
    index: usize,
    rx: mpsc::Receiver<Command>,
    init_tx: mpsc::SyncSender<Result<(), WasmError>>,
    ticks_enabled: Arc<AtomicBool>,
    allow_ticks: bool,
) {
    let engine = match shared_engine() {
        Ok(engine) => engine,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };
    let pre = match build_pre(&engine, &shared.component) {
        Ok(pre) => pre,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = init_tx.send(Err(WasmError::Runtime(format!(
                "failed to create wasm worker runtime: {err}"
            ))));
            return;
        }
    };
    let resources = InstanceResources {
        databases: shared.databases.manager(),
        shared_kv: shared.site_kv.clone(),
    };
    let config = &shared.config;
    if let Err(err) = apply_worker_test_hook(&shared, index) {
        let _ = init_tx.send(Err(err));
        return;
    }
    let mut loaded = match rt.block_on(instantiate_with_timeout(
        &engine,
        &pre,
        config,
        &shared.mounts,
        &resources,
    )) {
        Ok(loaded) => Some(loaded),
        Err(err) => {
            let _ = init_tx.send(Err(WasmError::Load(format!(
                "failed to instantiate component: {err}"
            ))));
            return;
        }
    };
    let _ = init_tx.send(Ok(()));

    let schedule_interval = if allow_ticks {
        config.wasm.schedule_interval
    } else {
        None
    };
    let mut next_tick: Option<Instant> = schedule_interval.map(|interval| Instant::now() + interval);
    loop {
        if let Some(due) = next_tick {
            if Instant::now() >= due {
                if ticks_enabled.load(Ordering::Acquire) {
                    process_tick_guarded(
                        &rt,
                        &mut loaded,
                        config,
                        &engine,
                        &pre,
                        &shared.mounts,
                        &resources,
                    );
                    next_tick = schedule_interval.map(|interval| Instant::now() + interval);
                } else {
                    // Background ticking was stopped (hot reload/retire): keep
                    // serving draining requests but never tick again.
                    next_tick = None;
                }
                continue;
            }
            let wait = due.saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
                Ok(Command::Request { req, reply }) => {
                    let result = process_request_guarded(
                        &rt,
                        &mut loaded,
                        *req,
                        config,
                        &engine,
                        &pre,
                        &shared.mounts,
                        &resources,
                    );
                    let _ = reply.send(result);
                }
                Ok(Command::Shutdown) => break,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }
        let command = match rx.recv() {
            Ok(command) => command,
            Err(_) => break,
        };
        match command {
            Command::Request { req, reply } => {
                let result = process_request_guarded(
                    &rt,
                    &mut loaded,
                    *req,
                    config,
                    &engine,
                    &pre,
                    &shared.mounts,
                    &resources,
                );
                let _ = reply.send(result);
            }
            // Requests queued before Shutdown are drained above; stop only
            // once the ordered Shutdown sentinel is reached.
            Command::Shutdown => break,
        }
    }
    drop(loaded);
    drop(resources);
}

fn run_scheduler_worker(
    shared: Arc<SharedSite>,
    rx: mpsc::Receiver<SchedulerCommand>,
    init_tx: mpsc::SyncSender<Result<(), WasmError>>,
    ticks_enabled: Arc<AtomicBool>,
) {
    let Some(schedule_interval) = shared.config.wasm.schedule_interval else {
        let _ = init_tx.send(Err(WasmError::Runtime(
            "wasm scheduler worker requires schedule_interval".to_string(),
        )));
        return;
    };
    let engine = match shared_engine() {
        Ok(engine) => engine,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };
    let pre = match build_pre(&engine, &shared.component) {
        Ok(pre) => pre,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = init_tx.send(Err(WasmError::Runtime(format!(
                "failed to create wasm scheduler runtime: {err}"
            ))));
            return;
        }
    };
    let resources = InstanceResources {
        databases: shared.databases.manager(),
        shared_kv: shared.site_kv.clone(),
    };
    let config = &shared.config;
    let mut loaded = match rt.block_on(instantiate_with_timeout(
        &engine,
        &pre,
        config,
        &shared.mounts,
        &resources,
    )) {
        Ok(loaded) => Some(loaded),
        Err(err) => {
            let _ = init_tx.send(Err(WasmError::Load(format!(
                "failed to instantiate component: {err}"
            ))));
            return;
        }
    };
    let _ = init_tx.send(Ok(()));

    let mut next_due: Option<Instant> = Some(Instant::now() + schedule_interval);
    loop {
        if let Some(due) = next_due {
            if Instant::now() >= due {
                if ticks_enabled.load(Ordering::Acquire) {
                    process_tick_guarded(
                        &rt,
                        &mut loaded,
                        config,
                        &engine,
                        &pre,
                        &shared.mounts,
                        &resources,
                    );
                    next_due = Some(Instant::now() + schedule_interval);
                } else {
                    next_due = None;
                }
                continue;
            }
            let wait = due.saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
                Ok(SchedulerCommand::Shutdown) => break,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(SchedulerCommand::Shutdown) | Err(_) => break,
            }
        }
    }
    drop(loaded);
    drop(resources);
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

async fn invoke_tick(
    loaded: &mut Loaded,
    config: &WasmConfig,
    now_ms: u64,
) -> Result<(), RequestFailure> {
    let deadline = Instant::now() + config.runtime_timeout;
    loaded.store.data_mut().reset_stdio();
    let request_cancel = loaded.store.data_mut().begin_request();
    let mut cancel_guard = RequestCancelGuard::new(request_cancel);
    configure_store(&mut loaded.store, config, deadline)
        .map_err(|err| RequestFailure::failed(format!("failed to configure store: {err:#}")))?;
    let Some(exports) = loaded.scheduler.as_ref() else {
        return Ok(());
    };
    let call = scheduler::call_tick(exports, &mut loaded.store, now_ms);
    match tokio::time::timeout(config.runtime_timeout, call).await {
        Ok(Ok(())) => {
            cancel_guard.disarm();
            Ok(())
        }
        Ok(Err(err)) => Err(map_call_error(err, deadline)),
        Err(_) => Err(RequestFailure::timed_out()),
    }
}

fn process_tick(
    rt: &tokio::runtime::Runtime,
    loaded: &mut Option<Loaded>,
    config: &WasmConfig,
    engine: &Engine,
    pre: &HostPre,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) {
    if loaded.is_none() {
        match rt.block_on(instantiate_with_timeout(
            engine, pre, config, mounts, resources,
        )) {
            Ok(instance) => *loaded = Some(instance),
            Err(_) => {
                tracing::error!(
                    site = %config.site_id,
                    kind = "instantiate_failed",
                    "wasm scheduled tick failed"
                );
                return;
            }
        }
    }
    let now_ms = now_unix_ms();
    let timeout = config.runtime_timeout;
    let outcome = {
        let instance = loaded.as_mut().expect("instance loaded");
        rt.block_on(async {
            match tokio::time::timeout(timeout, invoke_tick(instance, config, now_ms)).await {
                Ok(result) => result,
                Err(_) => Err(RequestFailure::timed_out()),
            }
        })
    };
    if let Some(instance) = loaded.as_mut() {
        instance.store.data_mut().flush_stdio(&config.site_id);
    }
    if let Err(failure) = outcome {
        *loaded = None;
        let kind = if failure.timeout {
            "timeout"
        } else {
            "failed"
        };
        tracing::error!(
            site = %config.site_id,
            kind,
            "wasm scheduled tick failed"
        );
    }
}

fn process_request(
    rt: &tokio::runtime::Runtime,
    loaded: &mut Option<Loaded>,
    req: RuntimeRequest,
    config: &WasmConfig,
    engine: &Engine,
    pre: &HostPre,
    mounts: &[ResolvedMount],
    resources: &InstanceResources,
) -> Result<RuntimeResponse, RuntimeError> {
    if req.body.len() > config.max_request_body {
        return Err(RuntimeError::Failed(format!(
            "request body exceeds limit of {} bytes",
            config.max_request_body
        )));
    }
    if loaded.is_none() {
        match rt.block_on(instantiate_with_timeout(
            engine, pre, config, mounts, resources,
        )) {
            Ok(instance) => *loaded = Some(instance),
            Err(err) => {
                return Err(RuntimeError::Unavailable(format!(
                    "failed to instantiate wasm component: {err}"
                )));
            }
        }
    }

    let timeout = config.runtime_timeout;
    let outcome = {
        let instance = loaded.as_mut().expect("instance loaded");
        rt.block_on(async {
            match tokio::time::timeout(timeout, handle_request(instance, req, config)).await {
                Ok(result) => result,
                Err(_) => Err(RequestFailure::timed_out()),
            }
        })
    };

    if let Some(instance) = loaded.as_mut() {
        instance.store.data_mut().flush_stdio(&config.site_id);
    }

    match outcome {
        Ok(resp) => Ok(resp),
        Err(failure) => {
            *loaded = None;
            if failure.timeout {
                Err(RuntimeError::Timeout)
            } else {
                Err(RuntimeError::Failed(failure.message))
            }
        }
    }
}

#[async_trait::async_trait]
impl SiteRuntime for WasmHandle {
    async fn handle(&self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return Err(RuntimeError::Unavailable(format!(
                "wasm runtime for site {} is shut down",
                self.inner.site_id
            )));
        }
        let reply_rx = self.pool.dispatch(req)?;
        match reply_rx.await {
            Ok(result) => result,
            Err(_) => Err(RuntimeError::Unavailable(
                "wasm worker stopped before replying".to_string(),
            )),
        }
    }

    fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        if let Some(scheduler) = &self.scheduler {
            let _ = scheduler.send(SchedulerCommand::Shutdown);
        }
        for sender in &self.pool.senders {
            let _ = sender.send(Command::Shutdown);
        }
    }

    fn stop_background(&self) {
        self.inner.ticks_enabled.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_fuel(fuel: Option<u64>) -> WasmConfig {
        WasmConfig {
            site_id: "wasm".into(),
            site_dir: Default::default(),
            data_dir: Default::default(),
            wasm: tessera_config::WasmConfig {
                fuel,
                ..Default::default()
            },
            settings: Default::default(),
            databases: Default::default(),
            shared_kv_host: None,
            runtime_timeout: Duration::from_millis(100),
            max_request_body: 1 << 20,
            max_response_body: 16 << 20,
        }
    }

    #[test]
    fn unset_fuel_imposes_no_default_cap() {
        assert_eq!(initial_fuel(&config_with_fuel(None)), u64::MAX);
        assert_eq!(initial_fuel(&config_with_fuel(Some(42))), 42);
    }

    #[test]
    fn worker_panic_is_caught_and_can_continue() {
        assert!(catch_worker_panic(|| -> u64 { panic!("injected host panic") }).is_err());
        assert_eq!(catch_worker_panic(|| 7), Ok(7));
    }
}
