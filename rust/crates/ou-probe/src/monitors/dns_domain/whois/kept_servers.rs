//! Keeps which server IANA names for the registry of an ending, so that a check asks the registry
//! at once, and still can when IANA does not answer.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long what IANA said is taken without asking again, as its list of RDAP services is.
pub(super) const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a kept server is taken after a question that IANA did not answer.
pub(super) const KEPT_WITHOUT_IANA: Duration = Duration::from_secs(60 * 60);

/// The server of a registry, as IANA named it last.
#[derive(Debug, Clone)]
pub(super) struct KeptServer {
    pub(super) server: String,
    /// When IANA is asked for it again.
    pub(super) ask_again_at: Instant,
}

/// By the server that is asked as IANA's, and the ending.
type KeptServers = HashMap<(String, String), KeptServer>;

fn kept_servers() -> &'static Mutex<KeptServers> {
    static KEPT: OnceLock<Mutex<KeptServers>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

/// The server that `iana` named last for the registry of `ending`.
pub(super) fn kept(iana: &str, ending: &str) -> Option<KeptServer> {
    let key = (iana.to_string(), ending.to_string());
    kept_servers().lock().get(&key).cloned()
}

/// Keeps `server` for the registry of `ending`. `iana` is asked again after `how_long`.
pub(super) fn keep(iana: &str, ending: &str, server: &str, how_long: Duration) {
    let kept = KeptServer {
        server: server.to_string(),
        ask_again_at: Instant::now() + how_long,
    };
    let key = (iana.to_string(), ending.to_string());
    kept_servers().lock().insert(key, kept);
}

/// The registry of `ending` did not answer. It may have moved, so `iana` is asked at the next
/// lookup.
pub(super) fn doubt(iana: &str, ending: &str) {
    let key = (iana.to_string(), ending.to_string());
    if let Some(kept) = kept_servers().lock().get_mut(&key) {
        kept.ask_again_at = Instant::now();
    }
}
