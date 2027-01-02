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

#[cfg(test)]
mod tests {
    use super::Http01ChallengeStore;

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
