mod acme;
mod deploy;
mod dns;
mod state;
mod targets;

#[cfg(test)]
pub(crate) mod test_support;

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
