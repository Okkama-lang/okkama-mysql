//! The adapter's own Tokio runtime. Okkama's reactor is not shared with
//! extensions (docs/extensions.md, "Async and threads"), so every network
//! operation runs here, on two worker threads for the whole process.
use std::sync::OnceLock;
use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// The process-wide runtime, started on first use.
pub fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("okkama-mysql")
            .enable_all()
            .build()
            .expect("okkama-mysql: cannot start the Tokio runtime")
    })
}
