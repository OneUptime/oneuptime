//! The server's cache, where this crate keeps what one batch says for those after it: that a
//! host was written a moment ago, when a Proxmox node last pushed, what a counter of an
//! OpenStack instance last held, the iOS crashes an install reported.
//!
//! It is Valkey where one is set up, which every ingest process shares, and the server's own
//! process where none is (#17502): who keeps something here need not know which.

use ou_cache::{LocalCacheBackend, ServerCache};
use parking_lot::RwLock;
use std::sync::{Arc, LazyLock};

/// How much a process keeps that was given no cache: a test's.
const ENTRIES_WHERE_NONE_WAS_GIVEN: u64 = 10_000;

static CACHE: LazyLock<RwLock<Arc<dyn ServerCache>>> = LazyLock::new(|| {
    RwLock::new(Arc::new(LocalCacheBackend::new(
        ENTRIES_WHERE_NONE_WAS_GIVEN,
    )))
});

/// Gives this process the server's cache, as the server starts.
pub fn configure(cache: Arc<dyn ServerCache>) {
    *CACHE.write() = cache;
}

/// The server's cache.
pub(crate) fn server_cache() -> Arc<dyn ServerCache> {
    Arc::clone(&CACHE.read())
}
