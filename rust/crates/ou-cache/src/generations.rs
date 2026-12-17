//! How long a process goes by a key's shared generation it read from Valkey
//! before it reads it again (Node's `CacheGenerations.getSharedReadTtlMs`):
//! `CACHE_GENERATIONS_SHARED_READ_TTL_MS`, read once as the server starts,
//! else a second. Every reader of generations in the process (telemetry
//! ingestion keys, API key permissions) goes by it.

use ou_config::{ConfigWarning, EnvSource};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Node's `SHARED_READ_TTL_MS`: what a process goes by when nothing is set.
pub const DEFAULT_SHARED_READ_TTL: Duration = Duration::from_millis(1_000);

/// Node's `MIN_CONFIGURED_TTL_MS`: the shortest the setting may make it.
pub const MIN_SHARED_READ_TTL: Duration = Duration::from_millis(100);

/// What the server set it to as it started, in milliseconds; 0 until then.
static CONFIGURED_SHARED_READ_TTL_MS: AtomicU64 = AtomicU64::new(0);

/// `CACHE_GENERATIONS_SHARED_READ_TTL_MS`: a whole number of milliseconds of
/// at least 100, else [`DEFAULT_SHARED_READ_TTL`]; a value that is no such
/// number is a warning.
pub fn shared_read_ttl_from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Duration {
    let default = duration_ms(DEFAULT_SHARED_READ_TTL);
    let ms = env.parse_int(
        "CACHE_GENERATIONS_SHARED_READ_TTL_MS",
        i64::try_from(default).unwrap_or(i64::MAX),
        Some(i64::try_from(duration_ms(MIN_SHARED_READ_TTL)).unwrap_or(i64::MAX)),
        None,
        warnings,
    );
    Duration::from_millis(u64::try_from(ms).unwrap_or(default))
}

/// Has every reader of generations in this process go by `ttl` from now on.
pub fn set_shared_read_ttl(ttl: Duration) {
    let ms = duration_ms(ttl.max(MIN_SHARED_READ_TTL));
    CONFIGURED_SHARED_READ_TTL_MS.store(ms, Ordering::Relaxed);
}

/// How long a shared generation read from Valkey is gone by now.
pub fn shared_read_ttl() -> Duration {
    match CONFIGURED_SHARED_READ_TTL_MS.load(Ordering::Relaxed) {
        0 => DEFAULT_SHARED_READ_TTL,
        ms => Duration::from_millis(ms),
    }
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: Option<&str>) -> (Duration, usize) {
        let env = EnvSource::from_pairs(
            value.map(|value| ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", value)),
        );
        let mut warnings = Vec::new();
        let ttl = shared_read_ttl_from_env(&env, &mut warnings);
        (ttl, warnings.len())
    }

    #[test]
    fn the_setting_is_read_from_100_milliseconds() {
        assert_eq!(read(None), (Duration::from_secs(1), 0));
        assert_eq!(read(Some("")), (Duration::from_secs(1), 0));
        assert_eq!(read(Some("250")), (Duration::from_millis(250), 0));
        assert_eq!(read(Some("100")), (Duration::from_millis(100), 0));
        assert_eq!(read(Some("30000")), (Duration::from_secs(30), 0));
        // Below 100 ms, or not a whole number: a warning, and a second.
        assert_eq!(read(Some("99")), (Duration::from_secs(1), 1));
        assert_eq!(read(Some("1.5s")), (Duration::from_secs(1), 1));
    }

    #[test]
    fn what_the_server_sets_is_what_every_reader_goes_by() {
        // Each test runs in a process of its own (nextest).
        assert_eq!(shared_read_ttl(), DEFAULT_SHARED_READ_TTL);
        set_shared_read_ttl(Duration::from_millis(250));
        assert_eq!(shared_read_ttl(), Duration::from_millis(250));
        set_shared_read_ttl(Duration::from_millis(5));
        assert_eq!(shared_read_ttl(), MIN_SHARED_READ_TTL);
    }
}
