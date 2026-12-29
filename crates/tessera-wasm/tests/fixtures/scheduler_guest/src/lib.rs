use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

wit_bindgen::generate!({
    path: "wit",
    world: "scheduler-guest",
    generate_all,
});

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
        let body = match path {
            "/ticks" => format!(
                "{}:{}",
                TICKS.load(Ordering::SeqCst),
                LAST_NOW.load(Ordering::SeqCst)
            ),
            "/trap-tick" => {
                TRAP_NEXT.store(true, Ordering::SeqCst);
                "ok".to_string()
            }
            "/hang-tick" => {
                HANG_NEXT.store(true, Ordering::SeqCst);
                "ok".to_string()
            }
            _ => "ok".to_string(),
        };
        respond(response_out, 200, "text/plain", body.as_bytes());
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
        TICKS.fetch_add(1, Ordering::SeqCst);
        LAST_NOW.store(now_ms, Ordering::SeqCst);
    }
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
