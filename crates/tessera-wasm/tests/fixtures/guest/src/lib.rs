use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Read, Write as _};

use wasi::http::types::{
    Fields, IncomingBody, IncomingRequest, Method, OutgoingBody, OutgoingRequest, OutgoingResponse,
    ResponseOutparam, Scheme,
};
use wasi::sockets::network::{ErrorCode as SocketError, IpAddressFamily, IpSocketAddress, Ipv4SocketAddress};
use wasi::sockets::udp::OutgoingDatagram;

mod config_store {
    wit_bindgen::generate!({
        path: "wit",
        world: "fixture:host/config-imports",
        generate_all,
    });
}

mod keyvalue_store {
    wit_bindgen::generate!({
        path: "wit",
        world: "fixture:host/keyvalue-imports",
        generate_all,
    });
}

mod database_imports {
    wit_bindgen::generate!({
        path: "wit",
        world: "fixture:host/database-imports",
        generate_all,
    });
}

mod shared_kv_imports {
    wit_bindgen::generate!({
        path: "wit",
        world: "fixture:host/shared-kv-imports",
        generate_all,
    });
}

struct DbState {
    connections: BTreeMap<String, database_imports::tessera::database::database::Connection>,
    transactions: BTreeMap<String, database_imports::tessera::database::database::Transaction>,
}

thread_local! {
    static KEYVALUE_BUCKET: RefCell<Option<keyvalue_store::wasi::keyvalue::store::Bucket>> =
        const { RefCell::new(None) };
    static DB_STATE: RefCell<DbState> = const {
        RefCell::new(DbState {
            connections: BTreeMap::new(),
            transactions: BTreeMap::new(),
        })
    };
}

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

        if path == "/args" {
            let args = wasi::cli::environment::get_arguments();
            respond(response_out, 200, "text/plain", args.join(",").as_bytes());
            return;
        }

        if path == "/stdin" {
            let stdin = wasi::cli::stdin::get_stdin();
            let data = stdin.blocking_read(16).unwrap_or_default();
            respond(response_out, 200, "text/plain", &data);
            return;
        }

        if path == "/env" {
            let key = query_param(&query, "key").unwrap_or_default();
            let value = wasi::cli::environment::get_environment()
                .into_iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v)
                .unwrap_or_default();
            respond(response_out, 200, "text/plain", value.as_bytes());
            return;
        }

        if path == "/settings" {
            if method_str != "GET" {
                respond(
                    response_out,
                    405,
                    "text/plain",
                    b"config store is read-only",
                );
                return;
            }
            match query_param(&query, "key") {
                Some(key) => match config_store::wasi::config::store::get(&key) {
                    Ok(Some(value)) => {
                        respond(response_out, 200, "text/plain", value.as_bytes());
                    }
                    Ok(None) => {
                        respond(response_out, 200, "text/plain", b"");
                    }
                    Err(err) => {
                        let message = format!("config get error: {err:?}");
                        respond(response_out, 500, "text/plain", message.as_bytes());
                    }
                },
                None => match config_store::wasi::config::store::get_all() {
                    Ok(mut pairs) => {
                        pairs.sort();
                        let text = pairs
                            .into_iter()
                            .map(|(k, v)| format!("{k}={v}\n"))
                            .collect::<String>();
                        respond(response_out, 200, "text/plain", text.as_bytes());
                    }
                    Err(err) => {
                        let message = format!("config get-all error: {err:?}");
                        respond(response_out, 500, "text/plain", message.as_bytes());
                    }
                },
            }
            return;
        }

        if path == "/read-public" {
            let file = query_param(&query, "file").unwrap_or_default();
            match read_preopened("/public", &file) {
                Ok(data) => respond(response_out, 200, "text/plain", &data),
                Err(err) => {
                    let message = format!("read failed: {err}");
                    respond(response_out, 403, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/write-data" {
            let file = query_param(&query, "file").unwrap_or_else(|| "out.txt".to_string());
            let body = read_body(&request);
            match write_preopened("/data", &file, &body) {
                Ok(()) => respond(response_out, 200, "text/plain", &body),
                Err(err) => {
                    let message = format!("write failed: {err}");
                    respond(response_out, 403, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/write-site" {
            let body = read_body(&request);
            match write_preopened("/public", "out.txt", &body) {
                Ok(()) => respond(response_out, 200, "text/plain", b"written"),
                Err(err) => {
                    let message = format!("write failed: {err}");
                    respond(response_out, 403, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/tcp" {
            match handle_tcp(&query) {
                Ok(data) => respond(response_out, 200, "application/octet-stream", &data),
                Err(err) => {
                    let message = format!("tcp failed: {err}");
                    respond(response_out, 502, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/udp" {
            match handle_udp(&query) {
                Ok(data) => respond(response_out, 200, "application/octet-stream", &data),
                Err(err) => {
                    let message = format!("udp failed: {err}");
                    respond(response_out, 502, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/outgoing" {
            match handle_outgoing(&query) {
                Ok((status, data)) => {
                    respond(response_out, status, "application/octet-stream", &data)
                }
                Err(err) => {
                    let message = format!("outgoing failed: {err}");
                    respond(response_out, 502, "text/plain", message.as_bytes());
                }
            }
            return;
        }

        if path == "/stdio" {
            let bytes = query_param(&query, "bytes")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let chunk = vec![b'o'; 4096.min(bytes.max(1))];
            let stdout = wasi::cli::stdout::get_stdout();
            let stderr = wasi::cli::stderr::get_stderr();
            let mut remaining = bytes;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                let _ = stdout.blocking_write_and_flush(&chunk[..n]);
                let _ = stderr.blocking_write_and_flush(&chunk[..n]);
                remaining -= n;
            }
            let text = format!("wrote {bytes}");
            respond(response_out, 200, "text/plain", text.as_bytes());
            return;
        }

        if path == "/clock" {
            let wall = wasi::clocks::wall_clock::now();
            let mono = wasi::clocks::monotonic_clock::now();
            let text = format!("wall={}.{} mono={mono}", wall.seconds, wall.nanoseconds);
            respond(response_out, 200, "text/plain", text.as_bytes());
            return;
        }

        if path == "/random" {
            let count = query_param(&query, "bytes")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(16);
            if count > 4096 {
                respond(response_out, 400, "text/plain", b"too many bytes");
                return;
            }
            let bytes = wasi::random::random::get_random_bytes(count as u64);
            let text = hex_bytes(&bytes);
            respond(response_out, 200, "text/plain", text.as_bytes());
            return;
        }

        if path == "/kv-open"
            || path == "/kv-set"
            || path == "/kv-get"
            || path == "/kv-exists"
            || path == "/kv-delete"
            || path == "/kv-list"
            || path == "/kv-inc"
            || path == "/kv-batch-set"
            || path == "/kv-batch-get"
            || path == "/kv-batch-delete"
        {
            handle_keyvalue(&path, &query, response_out);
            return;
        }

        if path == "/skv-get"
            || path == "/skv-set"
            || path == "/skv-exists"
            || path == "/skv-delete"
            || path == "/skv-expire"
            || path == "/skv-persist"
            || path == "/skv-ttl"
            || path == "/skv-inc"
            || path == "/skv-cas"
            || path == "/skv-keys"
        {
            handle_shared_kv(&path, &query, response_out);
            return;
        }

        if path == "/db-open"
            || path == "/db-query"
            || path == "/db-exec"
            || path == "/db-begin"
            || path == "/db-tx-query"
            || path == "/db-tx-exec"
            || path == "/db-tx-commit"
            || path == "/db-tx-rollback"
            || path == "/db-tx-drop"
            || path == "/db-close"
        {
            let body = read_body(&request);
            handle_database(&path, &query, &body, response_out);
            return;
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

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (n, v),
            None => (pair, ""),
        };
        if name == key {
            return Some(value.to_string());
        }
    }
    None
}

fn find_preopen(guest: &str) -> Result<wasi::filesystem::types::Descriptor, String> {
    wasi::filesystem::preopens::get_directories()
        .into_iter()
        .find(|(_, path)| path == guest)
        .map(|(descriptor, _)| descriptor)
        .ok_or_else(|| format!("preopen {guest} not mounted"))
}

fn read_preopened(guest: &str, file: &str) -> Result<Vec<u8>, String> {
    let root = find_preopen(guest)?;
    let descriptor = root
        .open_at(
            wasi::filesystem::types::PathFlags::SYMLINK_FOLLOW,
            file,
            wasi::filesystem::types::OpenFlags::empty(),
            wasi::filesystem::types::DescriptorFlags::READ,
        )
        .map_err(|err| format!("open {file}: {err:?}"))?;
    let mut data = Vec::new();
    let mut offset = 0u64;
    loop {
        let (chunk, eof) = descriptor
            .read(64 * 1024, offset)
            .map_err(|err| format!("read {file}: {err:?}"))?;
        offset += chunk.len() as u64;
        data.extend_from_slice(&chunk);
        if eof || chunk.is_empty() {
            break;
        }
    }
    Ok(data)
}

fn write_preopened(guest: &str, file: &str, data: &[u8]) -> Result<(), String> {
    let root = find_preopen(guest)?;
    let descriptor = root
        .open_at(
            wasi::filesystem::types::PathFlags::empty(),
            file,
            wasi::filesystem::types::OpenFlags::CREATE
                | wasi::filesystem::types::OpenFlags::TRUNCATE,
            wasi::filesystem::types::DescriptorFlags::WRITE,
        )
        .map_err(|err| format!("open {file} for write: {err:?}"))?;
    let written = descriptor
        .write(data, 0)
        .map_err(|err| format!("write {file}: {err:?}"))?;
    if written as usize != data.len() {
        return Err(format!("short write {written}/{}", data.len()));
    }
    Ok(())
}

fn parse_ipv4(host: &str) -> Result<(u8, u8, u8, u8), String> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return Err(format!("invalid ipv4 host: {host}"));
    }
    let mut out = [0u8; 4];
    for (index, part) in parts.iter().enumerate() {
        out[index] = part
            .parse::<u8>()
            .map_err(|_| format!("invalid ipv4 host: {host}"))?;
    }
    Ok((out[0], out[1], out[2], out[3]))
}

fn target_address(query: &str) -> Result<IpSocketAddress, String> {
    let host = query_param(query, "host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port = query_param(query, "port")
        .ok_or_else(|| "missing port".to_string())?
        .parse::<u16>()
        .map_err(|_| "invalid port".to_string())?;
    Ok(IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port,
        address: parse_ipv4(&host)?,
    }))
}

fn wait_ready(pollable: &wasi::io::poll::Pollable) {
    let _ = wasi::io::poll::poll(&[pollable]);
}

fn handle_tcp(query: &str) -> Result<Vec<u8>, String> {
    let remote = target_address(query)?;
    let network = wasi::sockets::instance_network::instance_network();
    let socket = wasi::sockets::tcp_create_socket::create_tcp_socket(IpAddressFamily::Ipv4)
        .map_err(|err| format!("create socket: {err:?}"))?;
    socket
        .start_connect(&network, remote)
        .map_err(|err| format!("start connect: {err:?}"))?;
    let (input, output) = loop {
        match socket.finish_connect() {
            Ok(streams) => break streams,
            Err(SocketError::WouldBlock) => {
                let pollable = socket.subscribe();
                wait_ready(&pollable);
            }
            Err(err) => return Err(format!("finish connect: {err:?}")),
        }
    };
    output
        .blocking_write_and_flush(b"ping")
        .map_err(|err| format!("write: {err:?}"))?;
    let mut data = Vec::new();
    loop {
        match input.blocking_read(16) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => data.extend_from_slice(&chunk),
            Err(err) => {
                if !data.is_empty() {
                    break;
                }
                return Err(format!("read: {err:?}"));
            }
        }
    }
    Ok(data)
}

fn handle_udp(query: &str) -> Result<Vec<u8>, String> {
    let remote = target_address(query)?;
    let network = wasi::sockets::instance_network::instance_network();
    let socket = wasi::sockets::udp_create_socket::create_udp_socket(IpAddressFamily::Ipv4)
        .map_err(|err| format!("create socket: {err:?}"))?;
    socket
        .start_bind(
            &network,
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: 0,
                address: (0, 0, 0, 0),
            }),
        )
        .map_err(|err| format!("start bind: {err:?}"))?;
    loop {
        match socket.finish_bind() {
            Ok(()) => break,
            Err(SocketError::WouldBlock) => {
                let pollable = socket.subscribe();
                wait_ready(&pollable);
            }
            Err(err) => return Err(format!("finish bind: {err:?}")),
        }
    }
    let (incoming, outgoing) = socket
        .stream(Some(remote))
        .map_err(|err| format!("stream: {err:?}"))?;
    loop {
        match outgoing.check_send() {
            Ok(permit) if permit > 0 => break,
            Ok(_) | Err(SocketError::WouldBlock) => {
                let pollable = outgoing.subscribe();
                wait_ready(&pollable);
            }
            Err(err) => return Err(format!("check send: {err:?}")),
        }
    }
    let sent = outgoing
        .send(&[OutgoingDatagram {
            data: b"ping".to_vec(),
            remote_address: Some(remote),
        }])
        .map_err(|err| format!("send: {err:?}"))?;
    if sent == 0 {
        return Err("send: no datagram sent".to_string());
    }
    loop {
        let pollable = incoming.subscribe();
        wait_ready(&pollable);
        match incoming.receive(1) {
            Ok(datagrams) if !datagrams.is_empty() => {
                return Ok(datagrams.into_iter().next().unwrap().data);
            }
            Ok(_) | Err(SocketError::WouldBlock) => continue,
            Err(err) => return Err(format!("receive: {err:?}")),
        }
    }
}

fn split_url(url: &str) -> Result<(Scheme, String, String), String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("http://") {
        (Scheme::Http, rest)
    } else if let Some(rest) = url.strip_prefix("https://") {
        (Scheme::Https, rest)
    } else {
        return Err(format!("unsupported url: {url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("missing authority in url: {url}"));
    }
    Ok((scheme, authority.to_string(), path.to_string()))
}

fn handle_outgoing(query: &str) -> Result<(u16, Vec<u8>), String> {
    let url = query_param(query, "url").ok_or_else(|| "missing url".to_string())?;
    let (scheme, authority, path) = split_url(&url)?;
    let request = OutgoingRequest::new(Fields::new());
    request
        .set_method(&Method::Get)
        .map_err(|_| "set method failed".to_string())?;
    request
        .set_scheme(Some(&scheme))
        .map_err(|_| "set scheme failed".to_string())?;
    request
        .set_authority(Some(&authority))
        .map_err(|_| "set authority failed".to_string())?;
    request
        .set_path_with_query(Some(&path))
        .map_err(|_| "set path failed".to_string())?;
    let body = request.body().map_err(|_| "request body failed".to_string())?;
    OutgoingBody::finish(body, None).map_err(|err| format!("finish body: {err:?}"))?;

    let future = wasi::http::outgoing_handler::handle(request, None)
        .map_err(|err| format!("handle: {err:?}"))?;
    let response = loop {
        match future.get() {
            Some(Ok(Ok(response))) => break response,
            Some(Ok(Err(err))) => return Err(format!("response error: {err:?}")),
            Some(Err(())) => return Err("response future error".to_string()),
            None => {
                let pollable = future.subscribe();
                wait_ready(&pollable);
            }
        }
    };
    let status = response.status();
    let incoming = response
        .consume()
        .map_err(|_| "consume failed".to_string())?;
    let mut data = Vec::new();
    if let Ok(stream) = incoming.stream() {
        loop {
            match stream.blocking_read(8192) {
                Ok(chunk) if chunk.is_empty() => break,
                Ok(chunk) => data.extend_from_slice(&chunk),
                Err(_) => break,
            }
        }
    }
    let _ = IncomingBody::finish(incoming);
    Ok((status, data))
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

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn with_kv_bucket<T>(
    f: impl FnOnce(
        &keyvalue_store::wasi::keyvalue::store::Bucket,
    ) -> Result<T, keyvalue_store::wasi::keyvalue::store::Error>,
) -> Result<T, String> {
    KEYVALUE_BUCKET.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let bucket = keyvalue_store::wasi::keyvalue::store::open("")
                .map_err(|err| format!("open: {err:?}"))?;
            *slot = Some(bucket);
        }
        let bucket = slot.as_ref().expect("bucket initialized");
        f(bucket).map_err(|err| format!("kv: {err:?}"))
    })
}

fn handle_keyvalue(path: &str, query: &str, response_out: ResponseOutparam) {
    use keyvalue_store::wasi::keyvalue::{atomics, batch, store};

    match path {
        "/kv-open" => {
            let bucket_id = query_param(query, "bucket").unwrap_or_default();
            match store::open(&bucket_id) {
                Ok(_) => respond(response_out, 200, "text/plain", b"ok"),
                Err(store::Error::NoSuchStore) => {
                    respond(response_out, 404, "text/plain", b"no-such-store")
                }
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-set" => {
            let (Some(key), Some(value)) =
                (query_param(query, "key"), query_param(query, "value"))
            else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            match with_kv_bucket(|bucket| bucket.set(&key, value.as_bytes())) {
                Ok(()) => respond(response_out, 200, "text/plain", b"ok"),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-get" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            match with_kv_bucket(|bucket| bucket.get(&key)) {
                Ok(Some(value)) => {
                    respond(response_out, 200, "application/octet-stream", &value)
                }
                Ok(None) => respond(response_out, 200, "text/plain", b""),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-exists" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            match with_kv_bucket(|bucket| bucket.exists(&key)) {
                Ok(exists) => respond(
                    response_out,
                    200,
                    "text/plain",
                    if exists { b"true" } else { b"false" },
                ),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-delete" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            match with_kv_bucket(|bucket| bucket.delete(&key)) {
                Ok(()) => respond(response_out, 200, "text/plain", b"ok"),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-list" => match with_kv_bucket(|bucket| bucket.list_keys(None)) {
            Ok(mut response) => {
                response.keys.sort();
                let text = response.keys.join(",");
                respond(response_out, 200, "text/plain", text.as_bytes());
            }
            Err(_) => respond(response_out, 500, "text/plain", b"err"),
        },
        "/kv-inc" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let delta = match query_param(query, "delta") {
                Some(value) => match value.parse::<u64>() {
                    Ok(delta) => delta,
                    Err(_) => {
                        respond(response_out, 400, "text/plain", b"invalid delta");
                        return;
                    }
                },
                None => 1,
            };
            match with_kv_bucket(|bucket| atomics::increment(bucket, &key, delta)) {
                Ok(value) => {
                    let text = value.to_string();
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-batch-set" => {
            let Some(raw) = query_param(query, "pairs") else {
                respond(response_out, 400, "text/plain", b"invalid pairs");
                return;
            };
            let mut pairs = Vec::new();
            for entry in raw.split(',').filter(|entry| !entry.is_empty()) {
                let Some((key, value)) = entry.split_once(':') else {
                    respond(response_out, 400, "text/plain", b"invalid pairs");
                    return;
                };
                pairs.push((key.to_string(), value.as_bytes().to_vec()));
            }
            match with_kv_bucket(|bucket| batch::set_many(bucket, &pairs)) {
                Ok(()) => respond(response_out, 200, "text/plain", b"ok"),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-batch-get" => {
            let Some(raw) = query_param(query, "keys") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let keys: Vec<String> = raw
                .split(',')
                .filter(|key| !key.is_empty())
                .map(str::to_string)
                .collect();
            match with_kv_bucket(|bucket| batch::get_many(bucket, &keys)) {
                Ok(entries) => {
                    let text = entries
                        .into_iter()
                        .map(|entry| match entry {
                            Some((key, value)) => {
                                format!("{key}={}", String::from_utf8_lossy(&value))
                            }
                            None => "missing".to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        "/kv-batch-delete" => {
            let Some(raw) = query_param(query, "keys") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let keys: Vec<String> = raw
                .split(',')
                .filter(|key| !key.is_empty())
                .map(str::to_string)
                .collect();
            match with_kv_bucket(|bucket| batch::delete_many(bucket, &keys)) {
                Ok(()) => respond(response_out, 200, "text/plain", b"ok"),
                Err(_) => respond(response_out, 500, "text/plain", b"err"),
            }
        }
        _ => respond(response_out, 404, "text/plain", b"not found"),
    }
}

fn query_bool(query: &str, name: &str) -> bool {
    matches!(
        query_param(query, name).as_deref(),
        Some("true") | Some("1")
    )
}

fn parse_skv_scalar(raw: &str) -> Option<shared_kv_imports::tessera::shared_kv::store::Scalar> {
    use shared_kv_imports::tessera::shared_kv::store::Scalar;
    if raw == "null" {
        return Some(Scalar::Null);
    }
    let (kind, value) = raw.split_once(':')?;
    match kind {
        "null" => Some(Scalar::Null),
        "bool" => match value {
            "true" => Some(Scalar::Boolean(true)),
            "false" => Some(Scalar::Boolean(false)),
            _ => None,
        },
        "int" => value.parse::<i64>().ok().map(Scalar::Integer),
        "float" => value.parse::<f64>().ok().map(Scalar::Float),
        "text" => Some(Scalar::Text(value.to_string())),
        "bytes" => decode_hex(value).map(Scalar::Bytes),
        _ => None,
    }
}

fn parse_skv_value(
    kind: &str,
    value: &str,
) -> Option<shared_kv_imports::tessera::shared_kv::store::Value> {
    use shared_kv_imports::tessera::shared_kv::store::Value;
    match kind {
        "null" => Some(Value::Null),
        "bool" => match value {
            "true" => Some(Value::Boolean(true)),
            "false" => Some(Value::Boolean(false)),
            _ => None,
        },
        "int" => value.parse::<i64>().ok().map(Value::Integer),
        "float" => value.parse::<f64>().ok().map(Value::Float),
        "text" => Some(Value::Text(value.to_string())),
        "bytes" => Some(Value::Bytes(value.as_bytes().to_vec())),
        "list" => {
            let mut items = Vec::new();
            for part in value.split(';').filter(|part| !part.is_empty()) {
                items.push(parse_skv_scalar(part)?);
            }
            Some(Value::List(items))
        }
        "map" => {
            let mut entries = Vec::new();
            for part in value.split(';').filter(|part| !part.is_empty()) {
                let (key, scalar) = part.split_once('=')?;
                entries.push((key.to_string(), parse_skv_scalar(scalar)?));
            }
            Some(Value::Map(entries))
        }
        _ => None,
    }
}

fn format_skv_scalar(value: &shared_kv_imports::tessera::shared_kv::store::Scalar) -> String {
    use shared_kv_imports::tessera::shared_kv::store::Scalar;
    match value {
        Scalar::Null => "null".to_string(),
        Scalar::Boolean(flag) => format!("bool:{flag}"),
        Scalar::Integer(integer) => format!("int:{integer}"),
        Scalar::Float(float) => format!("float:{float}"),
        Scalar::Text(text) => format!("text:{text}"),
        Scalar::Bytes(bytes) => format!("bytes:{}", hex_bytes(bytes)),
    }
}

fn format_skv_value(value: &shared_kv_imports::tessera::shared_kv::store::Value) -> String {
    use shared_kv_imports::tessera::shared_kv::store::Value;
    match value {
        Value::Null => "null".to_string(),
        Value::Boolean(flag) => format!("bool:{flag}"),
        Value::Integer(integer) => format!("int:{integer}"),
        Value::Float(float) => format!("float:{float}"),
        Value::Text(text) => format!("text:{text}"),
        Value::Bytes(bytes) => format!("bytes:{}", hex_bytes(bytes)),
        Value::List(items) => format!(
            "list:{}",
            items
                .iter()
                .map(format_skv_scalar)
                .collect::<Vec<_>>()
                .join(";")
        ),
        Value::Map(entries) => format!(
            "map:{}",
            entries
                .iter()
                .map(|(key, value)| format!("{key}={}", format_skv_scalar(value)))
                .collect::<Vec<_>>()
                .join(";")
        ),
    }
}

fn parse_skv_options(
    query: &str,
) -> Result<shared_kv_imports::tessera::shared_kv::store::WriteOptions, ()> {
    use shared_kv_imports::tessera::shared_kv::store::WriteOptions;
    let ttl_ms = match query_param(query, "ttl").or_else(|| query_param(query, "ttl_ms")) {
        None => None,
        Some(raw) => Some(raw.parse::<u64>().map_err(|_| ())?),
    };
    Ok(WriteOptions {
        ttl_ms,
        nx: query_bool(query, "nx"),
        xx: query_bool(query, "xx"),
        keep_ttl: query_bool(query, "keep_ttl"),
    })
}

fn skv_error_code(err: &shared_kv_imports::tessera::shared_kv::store::Error) -> &'static str {
    use shared_kv_imports::tessera::shared_kv::store::Error;
    match err {
        Error::InvalidArgument => "invalid-argument",
        Error::KeyTooLarge => "key-too-large",
        Error::ValueTooLarge => "value-too-large",
        Error::EntryTooLarge => "entry-too-large",
        Error::WrongType => "wrong-type",
        Error::Overflow => "overflow",
    }
}

fn respond_skv_error(
    response_out: ResponseOutparam,
    err: shared_kv_imports::tessera::shared_kv::store::Error,
) {
    let text = format!("err:{}", skv_error_code(&err));
    respond(response_out, 200, "text/plain", text.as_bytes());
}

fn handle_shared_kv(path: &str, query: &str, response_out: ResponseOutparam) {
    use shared_kv_imports::tessera::shared_kv::store::{self as skv, TtlStatus};

    match path {
        "/skv-get" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            match skv::get(&key) {
                Some(value) => {
                    let text = format_skv_value(&value);
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                None => respond(response_out, 200, "text/plain", b""),
            }
        }
        "/skv-set" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let kind = query_param(query, "type").unwrap_or_else(|| "text".to_string());
            let raw_value = query_param(query, "value").unwrap_or_default();
            let Some(value) = parse_skv_value(&kind, &raw_value) else {
                respond(response_out, 400, "text/plain", b"invalid value");
                return;
            };
            let Ok(options) = parse_skv_options(query) else {
                respond(response_out, 400, "text/plain", b"invalid options");
                return;
            };
            match skv::set(&key, &value, Some(options)) {
                Ok(applied) => {
                    let text = if applied { "true" } else { "false" };
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                Err(err) => respond_skv_error(response_out, err),
            }
        }
        "/skv-exists" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let text = if skv::exists(&key) { "true" } else { "false" };
            respond(response_out, 200, "text/plain", text.as_bytes());
        }
        "/skv-delete" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let text = if skv::delete(&key) { "true" } else { "false" };
            respond(response_out, 200, "text/plain", text.as_bytes());
        }
        "/skv-expire" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let Some(ttl_ms) = query_param(query, "ttl").and_then(|raw| raw.parse::<u64>().ok())
            else {
                respond(response_out, 400, "text/plain", b"invalid ttl");
                return;
            };
            match skv::expire(&key, ttl_ms) {
                Ok(applied) => {
                    let text = if applied { "true" } else { "false" };
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                Err(err) => respond_skv_error(response_out, err),
            }
        }
        "/skv-persist" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let text = if skv::persist(&key) { "true" } else { "false" };
            respond(response_out, 200, "text/plain", text.as_bytes());
        }
        "/skv-ttl" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let text = match skv::ttl(&key) {
                TtlStatus::Missing => "missing".to_string(),
                TtlStatus::Persistent => "persistent".to_string(),
                TtlStatus::Expiring(ms) => format!("expiring:{ms}"),
            };
            respond(response_out, 200, "text/plain", text.as_bytes());
        }
        "/skv-inc" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let delta = match query_param(query, "delta") {
                None => 1,
                Some(raw) => match raw.parse::<i64>() {
                    Ok(delta) => delta,
                    Err(_) => {
                        respond(response_out, 400, "text/plain", b"invalid delta");
                        return;
                    }
                },
            };
            match skv::increment(&key, delta) {
                Ok(value) => respond(
                    response_out,
                    200,
                    "text/plain",
                    value.to_string().as_bytes(),
                ),
                Err(err) => respond_skv_error(response_out, err),
            }
        }
        "/skv-cas" => {
            let Some(key) = query_param(query, "key") else {
                respond(response_out, 400, "text/plain", b"missing arg");
                return;
            };
            let kind = query_param(query, "type").unwrap_or_else(|| "text".to_string());
            let raw_value = query_param(query, "value").unwrap_or_default();
            let Some(value) = parse_skv_value(&kind, &raw_value) else {
                respond(response_out, 400, "text/plain", b"invalid value");
                return;
            };
            let expected = match query_param(query, "expected") {
                None => None,
                Some(raw) => {
                    let expected_kind =
                        query_param(query, "expected_type").unwrap_or_else(|| kind.clone());
                    let Some(parsed) = parse_skv_value(&expected_kind, &raw) else {
                        respond(response_out, 400, "text/plain", b"invalid expected value");
                        return;
                    };
                    Some(parsed)
                }
            };
            let Ok(options) = parse_skv_options(query) else {
                respond(response_out, 400, "text/plain", b"invalid options");
                return;
            };
            match skv::compare_and_swap(&key, expected.as_ref(), &value, Some(options)) {
                Ok(applied) => {
                    let text = if applied { "true" } else { "false" };
                    respond(response_out, 200, "text/plain", text.as_bytes());
                }
                Err(err) => respond_skv_error(response_out, err),
            }
        }
        "/skv-keys" => {
            let mut keys = skv::keys();
            keys.sort();
            let text = keys.join(",");
            respond(response_out, 200, "text/plain", text.as_bytes());
        }
        _ => respond(response_out, 404, "text/plain", b"not found"),
    }
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn query_params(query: &str, key: &str) -> Vec<String> {
    let mut values = Vec::new();
    for pair in query.split('&') {
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (n, v),
            None => (pair, ""),
        };
        if name == key {
            values.push(value.to_string());
        }
    }
    values
}

fn db_error_code(err: &database_imports::tessera::database::database::Error) -> &'static str {
    use database_imports::tessera::database::database::Error;
    match err {
        Error::InvalidArgument => "invalid-argument",
        Error::NotFound => "not-found",
        Error::NoDefaultConnection => "no-default-connection",
        Error::ReadOnlyConnection => "read-only-connection",
        Error::ReadOnlyTransaction => "read-only-transaction",
        Error::NestedTransaction => "nested-transaction",
        Error::TransactionClosed => "transaction-closed",
        Error::InvalidConfig => "invalid-config",
        Error::ConnectionFailed => "connection-failed",
        Error::OperationFailed => "operation-failed",
        Error::ConstraintViolation => "constraint-violation",
        Error::TooManyRequests => "too-many-requests",
        Error::ResultTooLarge => "result-too-large",
        Error::UnsupportedValue => "unsupported-value",
        Error::Canceled => "canceled",
    }
}

fn parse_db_param(raw: &str) -> Option<database_imports::tessera::database::database::Value> {
    use database_imports::tessera::database::database::Value;
    if raw == "null" {
        return Some(Value::Null);
    }
    let (kind, value) = raw.split_once(':')?;
    match kind {
        "bool" => match value {
            "true" => Some(Value::Boolean(true)),
            "false" => Some(Value::Boolean(false)),
            _ => None,
        },
        "int" => value.parse::<i64>().ok().map(Value::Integer),
        "float" => value.parse::<f64>().ok().map(Value::Float),
        "text" => Some(Value::Text(value.to_string())),
        "json" => Some(Value::Json(value.to_string())),
        _ => None,
    }
}

fn parse_db_params(
    query: &str,
) -> Option<Vec<database_imports::tessera::database::database::Value>> {
    query_params(query, "p")
        .iter()
        .map(|raw| parse_db_param(raw))
        .collect()
}

fn format_db_value(value: &database_imports::tessera::database::database::Value) -> String {
    use database_imports::tessera::database::database::Value;
    match value {
        Value::Null => "null".to_string(),
        Value::Boolean(flag) => format!("bool:{flag}"),
        Value::Integer(integer) => format!("int:{integer}"),
        Value::Float(float) => format!("float:{float}"),
        Value::Text(text) => format!("text:{text}"),
        Value::Json(text) => format!("json:{text}"),
    }
}

fn format_db_rows(rows: Vec<database_imports::tessera::database::database::Row>) -> String {
    rows.into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.name.cmp(&b.name));
            row.iter()
                .map(|column| format!("{}={}", column.name, format_db_value(&column.value)))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn respond_db_error(response_out: ResponseOutparam, code: &str) {
    if code == "missing arg" {
        respond(response_out, 400, "text/plain", b"missing arg");
    } else {
        let text = format!("err:{code}");
        respond(response_out, 200, "text/plain", text.as_bytes());
    }
}

fn handle_database(path: &str, query: &str, body: &[u8], response_out: ResponseOutparam) {
    use database_imports::tessera::database::database as db;

    let sql = String::from_utf8_lossy(body).to_string();
    let params = parse_db_params(query);
    if params.is_none() {
        respond(response_out, 400, "text/plain", b"invalid params");
        return;
    }
    let params = params.unwrap();

    match path {
        "/db-open" => {
            let slot = query_param(query, "slot").unwrap_or_else(|| "main".to_string());
            let name = query_param(query, "name");
            let mode = match query_param(query, "mode").as_deref() {
                Some("read") => db::Mode::Read,
                Some("write") => db::Mode::Write,
                _ => db::Mode::Auto,
            };
            let result = match db::open(name.as_deref(), mode) {
                Ok(connection) => {
                    DB_STATE.with(|cell| {
                        cell.borrow_mut().connections.insert(slot, connection);
                    });
                    Ok("ok".to_string())
                }
                Err(err) => Err(db_error_code(&err).to_string()),
            };
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-close" => {
            let slot = query_param(query, "slot").unwrap_or_else(|| "main".to_string());
            DB_STATE.with(|cell| {
                cell.borrow_mut().connections.remove(&slot);
            });
            respond(response_out, 200, "text/plain", b"ok");
        }
        "/db-query" => {
            let slot = query_param(query, "slot").unwrap_or_else(|| "main".to_string());
            let result = DB_STATE.with(|cell| {
                let state = cell.borrow();
                let Some(connection) = state.connections.get(&slot) else {
                    return Err("missing arg".to_string());
                };
                connection
                    .query(&sql, &params)
                    .map(format_db_rows)
                    .map_err(|err| db_error_code(&err).to_string())
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-exec" => {
            let slot = query_param(query, "slot").unwrap_or_else(|| "main".to_string());
            let result = DB_STATE.with(|cell| {
                let state = cell.borrow();
                let Some(connection) = state.connections.get(&slot) else {
                    return Err("missing arg".to_string());
                };
                connection
                    .exec(&sql, &params)
                    .map(|affected| affected.to_string())
                    .map_err(|err| db_error_code(&err).to_string())
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-begin" => {
            let slot = query_param(query, "slot").unwrap_or_else(|| "main".to_string());
            let tx_slot = query_param(query, "tx").unwrap_or_else(|| "tx".to_string());
            let result = DB_STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                let DbState {
                    connections,
                    transactions,
                } = &mut *state;
                let Some(connection) = connections.get(&slot) else {
                    return Err("missing arg".to_string());
                };
                match connection.begin_transaction() {
                    Ok(transaction) => {
                        transactions.insert(tx_slot, transaction);
                        Ok("ok".to_string())
                    }
                    Err(err) => Err(db_error_code(&err).to_string()),
                }
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-tx-query" => {
            let tx_slot = query_param(query, "tx").unwrap_or_else(|| "tx".to_string());
            let result = DB_STATE.with(|cell| {
                let state = cell.borrow();
                let Some(transaction) = state.transactions.get(&tx_slot) else {
                    return Err("missing arg".to_string());
                };
                transaction
                    .query(&sql, &params)
                    .map(format_db_rows)
                    .map_err(|err| db_error_code(&err).to_string())
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-tx-exec" => {
            let tx_slot = query_param(query, "tx").unwrap_or_else(|| "tx".to_string());
            let result = DB_STATE.with(|cell| {
                let state = cell.borrow();
                let Some(transaction) = state.transactions.get(&tx_slot) else {
                    return Err("missing arg".to_string());
                };
                transaction
                    .exec(&sql, &params)
                    .map(|affected| affected.to_string())
                    .map_err(|err| db_error_code(&err).to_string())
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-tx-commit" | "/db-tx-rollback" => {
            let tx_slot = query_param(query, "tx").unwrap_or_else(|| "tx".to_string());
            let result = DB_STATE.with(|cell| {
                let state = cell.borrow();
                let Some(transaction) = state.transactions.get(&tx_slot) else {
                    return Err("missing arg".to_string());
                };
                if path == "/db-tx-commit" {
                    transaction.commit()
                } else {
                    transaction.rollback()
                }
                .map(|()| "ok".to_string())
                .map_err(|err| db_error_code(&err).to_string())
            });
            match result {
                Ok(text) => respond(response_out, 200, "text/plain", text.as_bytes()),
                Err(code) => respond_db_error(response_out, &code),
            }
        }
        "/db-tx-drop" => {
            let tx_slot = query_param(query, "tx").unwrap_or_else(|| "tx".to_string());
            DB_STATE.with(|cell| {
                cell.borrow_mut().transactions.remove(&tx_slot);
            });
            respond(response_out, 200, "text/plain", b"ok");
        }
        _ => respond(response_out, 404, "text/plain", b"not found"),
    }
}
