mod acme;
mod challenge;
mod deploy;
mod dns;
mod manager;
mod state;
mod targets;

#[cfg(test)]
pub(crate) mod test_support;

pub use challenge::{Http01ChallengeStore, TlsAlpn01ChallengeStore};
pub use manager::{
    DEFAULT_CHECK_INTERVAL, DEFAULT_RENEW_BEFORE, SslManager, SslManagerConfig, TargetError,
};
pub use targets::{SslTarget, SslTargetsError, collect_targets};

#[derive(Debug, thiserror::Error)]
pub enum SslError {
    #[error("I/O error: {0}")]
    Io(String),
    #[error("state error: {0}")]
    State(String),
    #[error("ACME error: {0}")]
    Acme(String),
    #[error("DNS error: {0}")]
    Dns(String),
    #[error("deploy error: {0}")]
    Deploy(String),
    #[error("cancelled")]
    Cancelled,
}
