use std::io::{Read, Write as _};


use wasi::http::types::{
    Fields, IncomingBody, IncomingRequest, Method, OutgoingBody, OutgoingResponse, ResponseOutparam,
};

wasi::http::proxy::export!(Guest);

struct Guest;

static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl wasi::exports::http::incoming_handler::Guest for Guest {
    fn handle(request: IncomingRequest, response_out: ResponseOutparam) {
        let method = request.method();
        let method_str = match method {
            Method::Get => "GET".to_string(),
            Method::Head => "HEAD".to_string(),
            Method::Post => "POST".to_string(),
            Method::Put => "PUT".to_string(),
            Method::Delete => "DELETE".to_string(),
            Method::Connect => "CONNECT".to_string(),
            Method::Options => "OPTIONS".to_string(),
            Method::Trace => "TRACE".to_string(),
            Method::Patch => "PATCH".to_string(),
            Method::Other(s) => s,
        };

        let path_with_query = request.path_with_query().unwrap_or_default();
        let (path, query) = match path_with_query.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (path_with_query, String::new()),
        };

        if path == "/exit" {
            wasi::cli::exit::exit(Ok(()));
            return;
        }
        if path == "/trap" {
            unreachable!("guest trap requested");
        }
        if path == "/hang" {
            loop {
                std::hint::spin_loop();
            }
        }

        let headers = request.headers();
        if path == "/echo" {
            let body = read_body(&request);
            let header = pick_header(&headers);
            let body_text = String::from_utf8_lossy(&body);
            let json = format!(
                "{{\"method\":\"{}\",\"path\":\"{}\",\"query\":\"{}\",\"header\":\"{}\",\"body\":\"{}\"}}",
                escape(&method_str),
                escape(&path),
                escape(&query),
                escape(&header),
                escape(body_text.as_ref()),
            );
            respond(
                response_out,
                200,
                "application/json",
                json.as_bytes(),
            );
            return;
        }

        if path == "/counter" {
            let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            respond(
                response_out,
                200,
                "text/plain",
                count.to_string().as_bytes(),
            );
            return;
        }

        if path == "/status/404" {
            respond(response_out, 404, "text/plain", b"not found from wasm");
            return;
        }

        if path == "/big" {
            let fields = Fields::new();
            let resp = OutgoingResponse::new(fields);
            let _ = resp.set_status_code(200);
            let body_out = resp.body().unwrap();
            ResponseOutparam::set(response_out, Ok(resp));
            let mut stream = body_out.write().unwrap();
            let chunk = vec![b'x'; 1024 * 1024];
            for _ in 0..17 {
                if stream.write_all(&chunk).is_err() {
                    return;
                }
            }
            let _ = stream.flush();
            drop(stream);
            let _ = OutgoingBody::finish(body_out, None);
            return;
        }

        respond(response_out, 200, "text/plain", b"hello from wasm");
    }
}

fn read_body(request: &IncomingRequest) -> Vec<u8> {
    let incoming = match request.consume() {
        Ok(body) => body,
        Err(()) => return Vec::new(),
    };
    let mut data = Vec::new();
    if let Ok(mut stream) = incoming.stream() {
        let mut buf = [0u8; 8192];
        loop {
            match Read::read(&mut stream, &mut buf) {
                Ok(0) => break,
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
    }
    let _ = IncomingBody::finish(incoming);
    data
}

fn pick_header(headers: &Fields) -> String {
    let entries = headers.entries();
    let mut x_test: Vec<String> = Vec::new();
    let mut fallback = String::new();
    for (name, value) in entries {
        let value = String::from_utf8_lossy(&value).to_string();
        if name.eq_ignore_ascii_case("x-test") {
            x_test.push(value);
        } else if fallback.is_empty()
            && !name.eq_ignore_ascii_case("host")
            && !name.eq_ignore_ascii_case("content-length")
        {
            fallback = value;
        }
    }
    if !x_test.is_empty() {
        x_test.join(", ")
    } else {
        fallback
    }
}

fn escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn respond(response_out: ResponseOutparam, status: u16, content_type: &str, body: &[u8]) {
    let headers = Fields::new();
    let _ = headers.set("content-type", &[content_type.as_bytes().to_vec()]);
    let resp = OutgoingResponse::new(headers);
    let _ = resp.set_status_code(status);
    let body_out = resp.body().unwrap();
    ResponseOutparam::set(response_out, Ok(resp));
    let mut out = body_out.write().unwrap();
    let _ = out.write_all(body);
    let _ = out.flush();
    drop(out);
    let _ = OutgoingBody::finish(body_out, None);
}
