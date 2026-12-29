use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "scheduler-guest",
        generate_all,
    });
}

use bindings::exports::wasi::http::handler::Guest as HttpGuest;
use bindings::tessera;
use bindings::wasi;
use bindings::wit_stream;

static TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_NOW: AtomicU64 = AtomicU64::new(0);
static TRAP_NEXT: AtomicBool = AtomicBool::new(false);
static HANG_NEXT: AtomicBool = AtomicBool::new(false);

struct Component;

impl HttpGuest for Component {
    async fn handle(
        request: wasi::http::types::Request,
    ) -> Result<wasi::http::types::Response, wasi::http::types::ErrorCode> {
        let path_with_query = request.get_path_with_query().unwrap_or_default();
        let path = path_with_query.split('?').next().unwrap_or_default();
        let (status, body) = match path {
            "/ticks" => (
                200,
                format!(
                    "{}:{}",
                    TICKS.load(Ordering::SeqCst),
                    LAST_NOW.load(Ordering::SeqCst)
                ),
            ),
            "/trap-tick" => {
                TRAP_NEXT.store(true, Ordering::SeqCst);
                (200, "ok".to_string())
            }
            "/hang-tick" => {
                HANG_NEXT.store(true, Ordering::SeqCst);
                (200, "ok".to_string())
            }
            "/file-ticks" => (
                200,
                read_data_file("ticks")
                    .await
                    .map(|data| String::from_utf8_lossy(&data).into_owned())
                    .unwrap_or_default(),
            ),
            "/file-trap" => {
                if write_data_file("trap", b"1").await {
                    (200, "ok".to_string())
                } else {
                    (500, "write-failed".to_string())
                }
            }
            "/file-hang" => {
                if write_data_file("hang", b"1").await {
                    (200, "ok".to_string())
                } else {
                    (500, "write-failed".to_string())
                }
            }
            "/skv-get" => (
                200,
                match tessera::shared_kv::store::get("ticks".to_string()).await {
                    Some(tessera::shared_kv::store::Value::Integer(value)) => value.to_string(),
                    _ => String::new(),
                },
            ),
            _ => (200, "ok".to_string()),
        };
        Ok(respond(status, body.as_bytes()))
    }
}

impl bindings::exports::tessera::scheduler::handler::Guest for Component {
    async fn tick(now_ms: u64) {
        if HANG_NEXT.swap(false, Ordering::SeqCst) {
            loop {
                std::hint::spin_loop();
            }
        }
        if TRAP_NEXT.swap(false, Ordering::SeqCst) {
            panic!("scheduled trap");
        }
        if remove_data_file("hang").await {
            loop {
                std::hint::spin_loop();
            }
        }
        if remove_data_file("trap").await {
            panic!("scheduled trap");
        }
        let count = TICKS.fetch_add(1, Ordering::SeqCst) + 1;
        LAST_NOW.store(now_ms, Ordering::SeqCst);
        let _ = tessera::shared_kv::store::increment("ticks".to_string(), 1).await;
        let _ = write_data_file("ticks", format!("{count}:{now_ms}").as_bytes()).await;
    }
}

fn find_data_preopen() -> Option<wasi::filesystem::types::Descriptor> {
    wasi::filesystem::preopens::get_directories()
        .into_iter()
        .find(|(_, path)| path == "/data")
        .map(|(descriptor, _)| descriptor)
}

async fn read_data_file(name: &str) -> Option<Vec<u8>> {
    let root = find_data_preopen()?;
    let descriptor = root
        .open_at(
            wasi::filesystem::types::PathFlags::SYMLINK_FOLLOW,
            name.to_string(),
            wasi::filesystem::types::OpenFlags::empty(),
            wasi::filesystem::types::DescriptorFlags::READ,
        )
        .await
        .ok()?;
    let (stream, result) = descriptor.read_via_stream(0);
    let data = stream.collect().await;
    result.await.ok()?;
    Some(data)
}

async fn write_data_file(name: &str, data: &[u8]) -> bool {
    let Some(root) = find_data_preopen() else {
        return false;
    };
    let Ok(descriptor) = root
        .open_at(
            wasi::filesystem::types::PathFlags::empty(),
            name.to_string(),
            wasi::filesystem::types::OpenFlags::CREATE
                | wasi::filesystem::types::OpenFlags::TRUNCATE,
            wasi::filesystem::types::DescriptorFlags::WRITE,
        )
        .await
    else {
        return false;
    };
    let (mut writer, reader) = wit_stream::new::<u8>();
    let result = descriptor.write_via_stream(reader, 0);
    let remaining = writer.write_all(data.to_vec()).await;
    drop(writer);
    result.await.is_ok() && remaining.is_empty()
}

async fn remove_data_file(name: &str) -> bool {
    let Some(root) = find_data_preopen() else {
        return false;
    };
    root.unlink_file_at(name.to_string()).await.is_ok()
}

fn respond(status: u16, body: &[u8]) -> wasi::http::types::Response {
    use bindings::wasi::http::types::{Fields, Response};
    let headers = Fields::new();
    let _ = headers.set("content-type", &[b"text/plain".to_vec()]);
    let (mut writer, reader) = wit_stream::new::<u8>();
    let (trailers_writer, trailers_reader) = bindings::wit_future::new(|| Ok(None));
    let (resp, response_result) = Response::new(headers, Some(reader), trailers_reader);
    let _ = resp.set_status_code(status);
    let body = body.to_vec();
    wit_bindgen::spawn(async move {
        if !body.is_empty() {
            let _ = writer.write_all(body).await;
        }
        drop(writer);
        let _ = trailers_writer.write(Ok(None)).await;
        let _ = response_result.await;
    });
    resp
}

bindings::export!(Component with_types_in bindings);
