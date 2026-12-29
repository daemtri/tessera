use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

wit_bindgen::generate!({
    path: "wit",
    world: "scheduler-guest",
    generate_all,
});

use wasi::filesystem::preopens;
use wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
use wasi::http::types::{Fields, IncomingRequest, OutgoingBody, OutgoingResponse, ResponseOutparam};

static TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_NOW: AtomicU64 = AtomicU64::new(0);
static TRAP_NEXT: AtomicBool = AtomicBool::new(false);
static HANG_NEXT: AtomicBool = AtomicBool::new(false);

struct Component;

impl exports::wasi::http::incoming_handler::Guest for Component {
    fn handle(request: IncomingRequest, response_out: ResponseOutparam) {
        let path_with_query = request.path_with_query().unwrap_or_default();
        let path = path_with_query
            .split('?')
            .next()
            .unwrap_or_default();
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
                    .map(|data| String::from_utf8_lossy(&data).into_owned())
                    .unwrap_or_default(),
            ),
            "/file-trap" => {
                if write_data_file("trap", b"1") {
                    (200, "ok".to_string())
                } else {
                    (500, "write-failed".to_string())
                }
            }
            "/file-hang" => {
                if write_data_file("hang", b"1") {
                    (200, "ok".to_string())
                } else {
                    (500, "write-failed".to_string())
                }
            }
            "/skv-get" => (
                200,
                match tessera::shared_kv::store::get("ticks") {
                    Some(tessera::shared_kv::store::Value::Integer(value)) => value.to_string(),
                    _ => String::new(),
                },
            ),
            _ => (200, "ok".to_string()),
        };
        respond(response_out, status, "text/plain", body.as_bytes());
    }
}

impl exports::tessera::scheduler::handler::Guest for Component {
    fn tick(now_ms: u64) {
        if HANG_NEXT.swap(false, Ordering::SeqCst) {
            loop {
                std::hint::spin_loop();
            }
        }
        if TRAP_NEXT.swap(false, Ordering::SeqCst) {
            panic!("scheduled trap");
        }
        if remove_data_file("hang") {
            loop {
                std::hint::spin_loop();
            }
        }
        if remove_data_file("trap") {
            panic!("scheduled trap");
        }
        let count = TICKS.fetch_add(1, Ordering::SeqCst) + 1;
        LAST_NOW.store(now_ms, Ordering::SeqCst);
        let _ = tessera::shared_kv::store::increment("ticks", 1);
        let _ = write_data_file("ticks", format!("{count}:{now_ms}").as_bytes());
    }
}

fn find_data_preopen() -> Option<wasi::filesystem::types::Descriptor> {
    preopens::get_directories()
        .into_iter()
        .find(|(_, path)| path == "/data")
        .map(|(descriptor, _)| descriptor)
}

fn read_data_file(name: &str) -> Option<Vec<u8>> {
    let root = find_data_preopen()?;
    let descriptor = root
        .open_at(
            PathFlags::SYMLINK_FOLLOW,
            name,
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )
        .ok()?;
    let mut data = Vec::new();
    let mut offset = 0u64;
    loop {
        let (chunk, eof) = descriptor.read(64 * 1024, offset).ok()?;
        offset += chunk.len() as u64;
        data.extend_from_slice(&chunk);
        if eof || chunk.is_empty() {
            break;
        }
    }
    Some(data)
}

fn write_data_file(name: &str, data: &[u8]) -> bool {
    let Some(root) = find_data_preopen() else {
        return false;
    };
    let Ok(descriptor) = root.open_at(
        PathFlags::empty(),
        name,
        OpenFlags::CREATE | OpenFlags::TRUNCATE,
        DescriptorFlags::WRITE,
    ) else {
        return false;
    };
    let mut offset = 0u64;
    while (offset as usize) < data.len() {
        match descriptor.write(&data[offset as usize..], offset) {
            Ok(0) | Err(_) => return false,
            Ok(written) => offset += written,
        }
    }
    true
}

fn remove_data_file(name: &str) -> bool {
    let Some(root) = find_data_preopen() else {
        return false;
    };
    root.unlink_file_at(name).is_ok()
}

fn respond(response_out: ResponseOutparam, status: u16, content_type: &str, body: &[u8]) {
    let headers = Fields::new();
    let _ = headers.set("content-type", &[content_type.as_bytes().to_vec()]);
    let resp = OutgoingResponse::new(headers);
    let _ = resp.set_status_code(status);
    let body_out = resp.body().unwrap();
    ResponseOutparam::set(response_out, Ok(resp));
    let out = body_out.write().unwrap();
    let _ = out.blocking_write_and_flush(body);
    drop(out);
    let _ = OutgoingBody::finish(body_out, None);
}

export!(Component);
