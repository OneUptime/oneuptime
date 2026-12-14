//! What the real executors share: the stores a job reads and writes through
//! ([`ExecutorDeps`]), and the few things every domain file does alike.
//!
//! A job reads PostgreSQL as Node's job reads it, with the SQL its service's
//! reads come to, and writes a record through [`PgService`], as Node writes
//! it through the record's service: the hooks registered on the service for
//! the record's table run around the write, as Node's service hooks do. A
//! write Node makes straight to the table (`getRepository().update`, a query
//! of its own) is made straight to the table here too.

use crate::cron::HandlerError;
use async_trait::async_trait;
use ou_cache::{CacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PgService};
use ou_schema_ir::PgTableDescriptor;
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The stores and clients the real executors read and write through.
///
/// `service` is the server's own [`PgService`], with every record's hooks
/// registered on it, so a record a job writes is written as any other write
/// of it is. `cache` is the shared cache (Valkey), and `pubsub` its
/// publisher; `None` where Node's `CACHE_GENERATIONS_PUBSUB_ENABLED` is off.
/// The server sets the rest with the `with_` builders; [`ExecutorDeps::new`]
/// leaves them as a server with no such store would have them, as tests do.
#[derive(Clone)]
#[non_exhaustive]
pub struct ExecutorDeps {
    /// The primary database.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub service: Arc<PgService>,
    /// The shared cache.
    pub cache: Arc<dyn CacheBackend>,
    /// The shared cache's publisher, where generations are announced.
    pub pubsub: Option<Arc<dyn PubSubBackend>>,
    /// The telemetry store, ClickHouse. The server always sets it.
    pub clickhouse: Option<ClickHouseClient>,
    /// The shared Valkey itself, for what Node's jobs do with its client
    /// directly (locks, sorted sets, scripts). The server always sets it.
    pub valkey: Option<Arc<ValkeyCacheBackend>>,
    /// Where the name the product goes by comes from.
    pub branding: Arc<dyn BrandingSource>,
    /// The server's environment as the server read it, `config.env`
    /// included: what Node's jobs read from `process.env`.
    pub env: Arc<EnvSource>,
    /// Whether the server bills its projects (Node's `IsBillingEnabled`).
    pub billing_enabled: bool,
}

impl fmt::Debug for ExecutorDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The environment is left out: it holds the server's secrets.
        f.debug_struct("ExecutorDeps")
            .field("service", &self.service)
            .field("has_pubsub", &self.pubsub.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_valkey", &self.valkey.is_some())
            .field("branding", &self.branding)
            .field("billing_enabled", &self.billing_enabled)
            .finish_non_exhaustive()
    }
}

impl ExecutorDeps {
    /// The executors' stores: `pool`, `service` and the shared `cache`, with
    /// no publisher, ClickHouse or Valkey client, OneUptime's own branding,
    /// an empty environment and billing off.
    pub fn new(pool: PgPool, service: Arc<PgService>, cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            pool,
            service,
            cache,
            pubsub: None,
            clickhouse: None,
            valkey: None,
            branding: Arc::new(OneUptimeBranding),
            env: Arc::new(EnvSource::default()),
            billing_enabled: false,
        }
    }

    /// The same stores, announcing cache generations through `pubsub`.
    #[must_use]
    pub fn with_pubsub(mut self, pubsub: Arc<dyn PubSubBackend>) -> Self {
        self.pubsub = Some(pubsub);
        self
    }

    /// The same stores, with the telemetry store `clickhouse`.
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// The same stores, with the shared `valkey` itself.
    #[must_use]
    pub fn with_valkey(mut self, valkey: Arc<ValkeyCacheBackend>) -> Self {
        self.valkey = Some(valkey);
        self
    }

    /// The same stores, with the product's name read from `branding`.
    #[must_use]
    pub fn with_branding(mut self, branding: Arc<dyn BrandingSource>) -> Self {
        self.branding = branding;
        self
    }

    /// The same stores, with the server's environment `env`.
    #[must_use]
    pub fn with_env(mut self, env: impl Into<Arc<EnvSource>>) -> Self {
        self.env = env.into();
        self
    }

    /// The same stores, on a server that bills its projects or not.
    #[must_use]
    pub fn with_billing_enabled(mut self, billing_enabled: bool) -> Self {
        self.billing_enabled = billing_enabled;
        self
    }
}

/// Where a job reads the name the product goes by: Node's
/// `EnterpriseEdition.getProductBranding().productName`, which
/// `ProductBrandingText` writes in place of OneUptime.
#[async_trait]
pub trait BrandingSource: Send + Sync + fmt::Debug {
    /// The product name the installation set, as it set it; `None` for
    /// OneUptime's own.
    async fn product_name(&self) -> Option<String>;
}

/// OneUptime's own branding: no product name of its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct OneUptimeBranding;

#[async_trait]
impl BrandingSource for OneUptimeBranding {
    async fn product_name(&self) -> Option<String> {
        None
    }
}

/// The props of a job's reads and writes: Node's `{ isRoot: true }`.
pub fn root() -> InteractionProps {
    InteractionProps::root()
}

/// The table of `name`, as the schema has it.
pub fn table(name: &'static str) -> Result<&'static PgTableDescriptor, String> {
    ou_db_pg::find_table(name).ok_or_else(|| format!("the schema has no table {name}"))
}

/// A run that failed with `err`, as the job's own error.
pub fn failed(err: impl fmt::Display) -> HandlerError {
    HandlerError::Failed(describe(err))
}

/// What went wrong, in the error's own words (Node's `error.message`).
pub fn describe(err: impl fmt::Display) -> String {
    err.to_string()
}

/// The channel generations are announced on (`CacheGenerations.PUBSUB_CHANNEL`).
pub const CACHE_GENERATIONS_CHANNEL: &str = "oneuptime:cache-generations:bump";

/// A new generation token, as `CacheGenerations.newToken` makes one: the time in
/// milliseconds in base 36, a dash and six random bytes in hex.
pub fn new_generation_token(now_ms: i64) -> String {
    let random = Uuid::new_v4();
    let hex: String = random.as_bytes()[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}-{hex}", to_base36(now_ms))
}

/// `n.toString(36)` for a time in milliseconds (never negative).
fn to_base36(n: i64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut rest = u64::try_from(n).unwrap_or(0);
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[usize::try_from(rest % 36).unwrap_or(0)]);
        rest /= 36;
        if rest == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

/// Starts a new generation of each of `keys` (each once) in `namespace`, as
/// `CacheGenerations.bump` does: a new token kept in the shared cache for `ttl`
/// under Node's `GlobalCache` key (`<namespace>-<key>`), then announced on
/// [`CACHE_GENERATIONS_CHANNEL`]. Never fails, as in Node: a token the cache
/// does not take is logged and not announced, and an announcement is best effort.
pub async fn bump_cache_generations(
    deps: &ExecutorDeps,
    namespace: &str,
    description: &str,
    keys: &[String],
    ttl: Duration,
) {
    let mut started: Vec<&String> = Vec::new();
    for key in keys {
        if !started.contains(&key) {
            started.push(key);
        }
    }
    for key in started {
        let token = new_generation_token(chrono::Utc::now().timestamp_millis());
        let stored = deps
            .cache
            .set(&format!("{namespace}-{key}"), token.clone(), ttl)
            .await;
        if let Err(err) = stored {
            tracing::warn!(
                "Generations of {description}: Redis did not take a change, so it counts in this process only until Redis answers again: {err}"
            );
            continue;
        }
        if let Some(pubsub) = &deps.pubsub {
            let payload = serde_json::json!([namespace, key, token]).to_string();
            if let Err(err) = pubsub.publish(CACHE_GENERATIONS_CHANNEL, payload).await {
                tracing::debug!(
                    "CacheGenerations: Pub/Sub publish failed (polling fallback still applies): {err}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base36_is_javascripts() {
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
        // (1765584000000).toString(36), run in Node.
        assert_eq!(to_base36(1_765_584_000_000), "mj3j4lc0");
        assert_eq!(to_base36(-5), "0");
    }

    #[test]
    fn a_token_is_the_time_and_six_random_bytes() {
        let token = new_generation_token(36);
        let (time, random) = token.split_once('-').unwrap_or_default();
        assert_eq!(time, "10");
        assert_eq!(random.len(), 12);
        assert!(random.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(new_generation_token(36), token);
    }

    #[test]
    fn errors_are_the_jobs_own() {
        assert_eq!(failed("no"), HandlerError::Failed("no".to_string()));
        assert!(table("ScheduledMaintenance").is_ok());
        assert_eq!(
            table("NoSuchTable").err(),
            Some("the schema has no table NoSuchTable".to_string())
        );
        assert!(root().is_root);
    }
}
