// Consumed by the ACME issuer in later tasks; keep the module's crate-visible
// surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::time::Duration;

use async_trait::async_trait;
use hickory_proto::op::{Message, MessageType, OpCode, Query};
use hickory_proto::rr::{Name, RData, RecordType};
use tokio::net::UdpSocket;

use crate::SslError;

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const DNS_UDP_BUFFER_SIZE: usize = 4096;

#[async_trait]
pub(crate) trait TxtLookup: Send + Sync {
    async fn query_txt(&self, server: &str, fqdn: &str) -> Result<Vec<String>, SslError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SystemTxtLookup;

#[async_trait]
impl TxtLookup for SystemTxtLookup {
    async fn query_txt(&self, server: &str, fqdn: &str) -> Result<Vec<String>, SslError> {
        let server = server.trim().trim_end_matches('.');
        if server.is_empty() {
            return Err(SslError::Dns("TXT lookup server is empty".to_string()));
        }
        let addresses: Vec<SocketAddr> = tokio::net::lookup_host((server, 53))
            .await
            .map_err(|err| {
                SslError::Dns(format!(
                    "failed to resolve authoritative nameserver {server}: {err}"
                ))
            })?
            .collect();
        if addresses.is_empty() {
            return Err(SslError::Dns(format!(
                "authoritative nameserver {server} resolved to no addresses"
            )));
        }
        let mut last_error = None;
        for addr in addresses {
            match query_txt_udp(addr, fqdn).await {
                Ok(values) => return Ok(values),
                Err(err) => last_error = Some(err),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            SslError::Dns(format!("TXT query to {server} failed for all addresses"))
        }))
    }
}

pub(crate) async fn query_txt_udp(addr: SocketAddr, fqdn: &str) -> Result<Vec<String>, SslError> {
    query_txt_udp_with_timeout(addr, fqdn, QUERY_TIMEOUT).await
}

async fn query_txt_udp_with_timeout(
    addr: SocketAddr,
    fqdn: &str,
    timeout: Duration,
) -> Result<Vec<String>, SslError> {
    let fqdn = fqdn.trim();
    let name = Name::from_ascii(fqdn)
        .map_err(|_| SslError::Dns(format!("invalid TXT query name: {fqdn}")))?;
    let query_id: u16 = rand::random();
    let mut query = Message::new(query_id, MessageType::Query, OpCode::Query);
    query.metadata.recursion_desired = false;
    query.add_query(Query::query(name, RecordType::TXT));
    let bytes = query
        .to_vec()
        .map_err(|_| SslError::Dns("failed to encode DNS TXT query".to_string()))?;

    let bind_addr = if addr.is_ipv4() {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        SocketAddr::from(([0u16; 8], 0))
    };
    let socket = UdpSocket::bind(bind_addr)
        .await
        .map_err(|err| SslError::Dns(format!("failed to bind UDP socket for TXT query: {err}")))?;
    socket
        .send_to(&bytes, addr)
        .await
        .map_err(|err| SslError::Dns(format!("failed to send TXT query to {addr}: {err}")))?;

    let mut buf = [0u8; DNS_UDP_BUFFER_SIZE];
    let (len, from) = tokio::time::timeout(timeout, socket.recv_from(&mut buf))
        .await
        .map_err(|_| SslError::Dns(format!("TXT query to {addr} timed out")))?
        .map_err(|err| {
            SslError::Dns(format!("failed to receive TXT response from {addr}: {err}"))
        })?;
    if from != addr {
        return Err(SslError::Dns(format!(
            "TXT response for {fqdn} came from unexpected address {from}"
        )));
    }

    let response = Message::from_vec(&buf[..len])
        .map_err(|_| SslError::Dns(format!("invalid DNS response from {addr}")))?;
    if response.metadata.id != query_id {
        return Err(SslError::Dns(format!(
            "DNS response from {addr} has mismatched ID"
        )));
    }
    if response.metadata.truncation {
        return Err(SslError::Dns(format!(
            "DNS response from {addr} is truncated"
        )));
    }
    if response.metadata.message_type != MessageType::Response {
        return Err(SslError::Dns(format!(
            "DNS message from {addr} is not a response"
        )));
    }

    let mut values = Vec::new();
    for record in &response.answers {
        if let RData::TXT(txt) = &record.data {
            let value: String = txt
                .txt_data
                .iter()
                .map(|part| String::from_utf8_lossy(part))
                .collect();
            values.push(value);
        }
    }
    Ok(values)
}

pub(crate) async fn lookup_txt_from_servers(
    fqdn: &str,
    servers: &[String],
    lookup: &dyn TxtLookup,
) -> Result<Vec<String>, SslError> {
    if servers.is_empty() {
        return Err(SslError::Dns(format!(
            "no authoritative nameservers available for {fqdn}"
        )));
    }
    let mut intersection: Option<Vec<String>> = None;
    for server in servers {
        let server = server.trim();
        if server.is_empty() {
            return Err(SslError::Dns(format!(
                "authoritative nameserver for {fqdn} is empty"
            )));
        }
        let values = lookup
            .query_txt(server, fqdn)
            .await
            .map_err(|err| SslError::Dns(format!("TXT query to {server} failed: {err}")))?;
        let mut unique = Vec::new();
        for value in values {
            if !unique.contains(&value) {
                unique.push(value);
            }
        }
        match &mut intersection {
            None => intersection = Some(unique),
            Some(current) => current.retain(|value| unique.contains(value)),
        }
    }
    Ok(intersection.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use async_trait::async_trait;
    use hickory_proto::op::{Message, MessageType, OpCode};
    use hickory_proto::rr::rdata::TXT;
    use hickory_proto::rr::{Name, RData, Record, RecordType};

    use super::*;

    struct MockLookup {
        servers: HashMap<String, Result<Vec<String>, String>>,
    }

    #[async_trait]
    impl TxtLookup for MockLookup {
        async fn query_txt(&self, server: &str, _fqdn: &str) -> Result<Vec<String>, SslError> {
            match self.servers.get(server) {
                Some(Ok(values)) => Ok(values.clone()),
                Some(Err(message)) => Err(SslError::Dns(message.clone())),
                None => Err(SslError::Dns(format!("unknown server {server}"))),
            }
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[tokio::test]
    async fn intersection_requires_all_servers_to_agree() {
        let lookup = MockLookup {
            servers: HashMap::from([
                ("ns1.example.com".to_string(), Ok(strings(&["a", "b"]))),
                ("ns2.example.com".to_string(), Ok(strings(&["b", "c"]))),
            ]),
        };
        let servers = strings(&["ns1.example.com", "ns2.example.com"]);
        let result = lookup_txt_from_servers("_acme-challenge.example.com", &servers, &lookup)
            .await
            .expect("intersection should succeed");
        assert_eq!(result, strings(&["b"]));
    }

    #[tokio::test]
    async fn intersection_preserves_first_server_order() {
        let lookup = MockLookup {
            servers: HashMap::from([
                ("ns1.example.com".to_string(), Ok(strings(&["z", "a", "m"]))),
                ("ns2.example.com".to_string(), Ok(strings(&["m", "z"]))),
            ]),
        };
        let servers = strings(&["ns1.example.com", "ns2.example.com"]);
        let result = lookup_txt_from_servers("_acme-challenge.example.com", &servers, &lookup)
            .await
            .expect("intersection should succeed");
        assert_eq!(result, strings(&["z", "m"]));
    }

    #[tokio::test]
    async fn lookup_fails_on_any_server_error_or_empty_servers() {
        let lookup = MockLookup {
            servers: HashMap::from([
                ("ns1.example.com".to_string(), Ok(strings(&["a"]))),
                (
                    "ns2.example.com".to_string(),
                    Err("query failed".to_string()),
                ),
            ]),
        };
        let servers = strings(&["ns1.example.com", "ns2.example.com"]);
        let err = lookup_txt_from_servers("_acme-challenge.example.com", &servers, &lookup)
            .await
            .expect_err("error on one server must fail");
        assert!(matches!(&err, SslError::Dns(_)));

        let err = lookup_txt_from_servers("_acme-challenge.example.com", &[], &lookup)
            .await
            .expect_err("empty server list must fail");
        assert!(matches!(&err, SslError::Dns(_)));

        let err = lookup_txt_from_servers("_acme-challenge.example.com", &[String::new()], &lookup)
            .await
            .expect_err("blank server must fail");
        assert!(matches!(&err, SslError::Dns(_)));
    }

    fn txt_response(query: &Message, parts: &[&[u8]]) -> Vec<u8> {
        let mut response = Message::response(query.metadata.id, OpCode::Query);
        let owner = Name::from_ascii("_acme-challenge.example.com.").expect("owner name");
        let txt = TXT::try_new(parts.iter().map(|part| part.to_vec())).expect("TXT data");
        response.add_answer(Record::from_rdata(owner, 60, RData::TXT(txt)));
        response.to_vec().expect("DNS response bytes")
    }

    #[tokio::test]
    async fn query_txt_udp_parses_txt_answers_from_fake_dns_server() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind fake DNS server");
        let addr = server.local_addr().expect("fake DNS address");
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (len, peer) = server.recv_from(&mut buf).await.expect("receive query");
            let query = Message::from_vec(&buf[..len]).expect("parse query");
            assert_eq!(query.metadata.message_type, MessageType::Query);
            assert_eq!(query.metadata.op_code, OpCode::Query);
            assert!(!query.metadata.recursion_desired);
            assert_eq!(query.queries.len(), 1);
            assert_eq!(query.queries[0].query_type(), RecordType::TXT);
            assert_eq!(
                query.queries[0].name().to_string().to_ascii_lowercase(),
                "_acme-challenge.example.com."
            );

            let bytes = txt_response(&query, &[b"token-", b"one"]);
            server.send_to(&bytes, peer).await.expect("send response");
            let (len, peer) = server.recv_from(&mut buf).await.expect("receive query");
            let query = Message::from_vec(&buf[..len]).expect("parse query");
            let bytes = txt_response(&query, &[b"token-two"]);
            server.send_to(&bytes, peer).await.expect("send response");
        });

        let values = query_txt_udp(addr, "_acme-challenge.example.com.")
            .await
            .expect("TXT query should succeed");
        assert_eq!(values, strings(&["token-one"]));

        let values = query_txt_udp(addr, "_acme-challenge.example.com.")
            .await
            .expect("second TXT query should succeed");
        assert_eq!(values, strings(&["token-two"]));
        task.await.expect("fake DNS task");
    }

    #[tokio::test]
    async fn query_txt_udp_rejects_invalid_id_mismatch_truncated_and_timeout() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind fake DNS server");
        let addr = server.local_addr().expect("fake DNS address");
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 512];

            let (_, peer) = server.recv_from(&mut buf).await.expect("receive query");
            server
                .send_to(b"not a dns message", peer)
                .await
                .expect("send invalid bytes");

            let (len, peer) = server.recv_from(&mut buf).await.expect("receive query");
            let query = Message::from_vec(&buf[..len]).expect("parse query");
            let mut response = Message::response(query.metadata.id.wrapping_add(1), OpCode::Query);
            let owner = Name::from_ascii("_acme-challenge.example.com.").expect("owner name");
            let txt = TXT::try_new([b"value".to_vec()].into_iter()).expect("TXT data");
            response.add_answer(Record::from_rdata(owner, 60, RData::TXT(txt)));
            server
                .send_to(&response.to_vec().expect("bytes"), peer)
                .await
                .expect("send bad id response");

            let (len, peer) = server.recv_from(&mut buf).await.expect("receive query");
            let query = Message::from_vec(&buf[..len]).expect("parse query");
            let mut response = Message::response(query.metadata.id, OpCode::Query);
            response.metadata.truncation = true;
            server
                .send_to(&response.to_vec().expect("bytes"), peer)
                .await
                .expect("send truncated response");
        });

        let err = query_txt_udp(addr, "_acme-challenge.example.com.")
            .await
            .expect_err("invalid DNS response must fail");
        assert!(matches!(&err, SslError::Dns(_)));

        let err = query_txt_udp(addr, "_acme-challenge.example.com.")
            .await
            .expect_err("mismatched query ID must fail");
        assert!(err.to_string().contains("ID"));

        let err = query_txt_udp(addr, "_acme-challenge.example.com.")
            .await
            .expect_err("truncated response must fail");
        assert!(err.to_string().contains("truncated"));
        task.await.expect("fake DNS task");

        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind silent DNS socket");
        let silent_addr = silent.local_addr().expect("silent DNS address");
        let err = query_txt_udp_with_timeout(
            silent_addr,
            "_acme-challenge.example.com.",
            Duration::from_millis(50),
        )
        .await
        .expect_err("missing response must time out");
        assert!(matches!(&err, SslError::Dns(_)));
        assert!(err.to_string().contains("timed out"));
    }
}
