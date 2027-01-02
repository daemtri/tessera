use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// In-memory store for active ACME HTTP-01 challenge tokens.
#[derive(Clone, Debug, Default)]
pub struct Http01ChallengeStore {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl Http01ChallengeStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, token: &str, key_authorization: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.insert(token.to_string(), key_authorization.to_string());
    }

    pub fn remove(&self, token: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.remove(token);
    }

    pub fn lookup(&self, token: &str) -> Option<String> {
        let map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.get(token).cloned()
    }
}

fn normalize_challenge_domain(domain: &str) -> String {
    domain
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// In-memory store for active ACME TLS-ALPN-01 challenge digests.
#[derive(Clone, Debug, Default)]
pub struct TlsAlpn01ChallengeStore {
    inner: Arc<Mutex<HashMap<String, [u8; 32]>>>,
}

impl TlsAlpn01ChallengeStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, domain: &str, digest: [u8; 32]) {
        let key = normalize_challenge_domain(domain);
        if key.is_empty() {
            return;
        }
        let mut map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.insert(key, digest);
    }

    pub fn remove(&self, domain: &str) {
        let key = normalize_challenge_domain(domain);
        let mut map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.remove(&key);
    }

    pub fn lookup(&self, domain: &str) -> Option<[u8; 32]> {
        let key = normalize_challenge_domain(domain);
        let map = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        map.get(&key).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{Http01ChallengeStore, TlsAlpn01ChallengeStore};

    #[test]
    fn tls_alpn01_store_normalizes_and_overwrites() {
        let store = TlsAlpn01ChallengeStore::new();
        let digest = [7u8; 32];
        assert_eq!(store.lookup("Example.COM."), None);
        store.insert(" Example.COM. ", digest);
        assert_eq!(store.lookup("example.com"), Some(digest));
        let other = [9u8; 32];
        store.insert("example.com", other);
        assert_eq!(store.lookup("EXAMPLE.com."), Some(other));
        store.remove("example.com");
        assert_eq!(store.lookup("example.com"), None);
        store.remove("example.com");
    }

    #[test]
    fn tls_alpn01_store_clone_shares_state() {
        let a = TlsAlpn01ChallengeStore::new();
        let b = a.clone();
        let digest = [3u8; 32];
        a.insert("example.com", digest);
        assert_eq!(b.lookup("example.com"), Some(digest));
        b.remove("example.com");
        assert_eq!(a.lookup("example.com"), None);
    }

    #[test]
    fn insert_lookup_remove_roundtrip() {
        let store = Http01ChallengeStore::new();
        assert_eq!(store.lookup("tok"), None);
        store.insert("tok", "tok.thumb");
        assert_eq!(store.lookup("tok").as_deref(), Some("tok.thumb"));
        store.remove("tok");
        assert_eq!(store.lookup("tok"), None);
        store.remove("tok");
    }

    #[test]
    fn clone_shares_state_and_insert_overwrites() {
        let a = Http01ChallengeStore::new();
        let b = a.clone();
        a.insert("tok", "v1");
        b.insert("tok", "v2");
        assert_eq!(a.lookup("tok").as_deref(), Some("v2"));
        b.remove("tok");
        assert_eq!(a.lookup("tok"), None);
    }
}
