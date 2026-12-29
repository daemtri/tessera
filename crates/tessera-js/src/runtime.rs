//! Shared Tokio runtime for asynchronous JS host operations (HTTP and database).

use std::sync::OnceLock;

pub(crate) fn shared() -> Result<&'static tokio::runtime::Runtime, ()> {
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, ()>> = OnceLock::new();
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("tessera-async")
            .build()
            .map_err(|_| ())
    }) {
        Ok(runtime) => Ok(runtime),
        Err(_) => Err(()),
    }
}
