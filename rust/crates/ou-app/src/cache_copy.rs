//! A server without Valkey counts and lists in its own memory, which ends with its process. What
//! the next process goes on with is copied to PostgreSQL while it changes, and once more as the
//! server stops (#17579), so a restart and an update lose nothing of it, and a server that is
//! killed only the last seconds.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ou_admin::delivery_ledger::LEDGER_KEYS_START;
use ou_admin::process_registry::PROCESS_REGISTRY_KEYS;
use ou_cache::LocalCacheBackend;
use ou_db_pg::copied_values::PgCopiedValues;
use sqlx::PgPool;
use tokio::time::MissedTickBehavior;

/// How often what changed is copied: what a server that is killed loses at most.
const COPY_EVERY: Duration = Duration::from_secs(10);

/// How long the last copy may take while the server stops.
const LAST_COPY_WITHIN: Duration = Duration::from_secs(3);

/// How the keys start that are copied. What they hold is counts, times, ids and names, and no
/// secret: the copy is written as it is.
pub fn copied_keys_start() -> impl Iterator<Item = &'static str> {
    // How many messages went out or failed in the last day, for each reason.
    LEDGER_KEYS_START
        .into_iter()
        // The server's processes, and how each of their boots ended.
        .chain(PROCESS_REGISTRY_KEYS)
}

/// The copy in PostgreSQL of what a server without Valkey keeps in `cache`.
#[derive(Debug, Clone)]
pub struct CacheCopy {
    cache: Arc<LocalCacheBackend>,
    copies: PgCopiedValues,
}

impl CacheCopy {
    pub fn new(cache: Arc<LocalCacheBackend>, pool: PgPool) -> Self {
        Self {
            cache,
            copies: PgCopiedValues::new(pool),
        }
    }

    /// Goes on with what the process before this one left.
    pub async fn take_back(&self) {
        match self.copies.read().await {
            Ok(copies) => {
                let taken = self.cache.take_back(copies);
                tracing::debug!(
                    taken,
                    "this server goes on with what the one before it counted"
                );
            }
            Err(error) => tracing::error!(
                %error,
                "Could not read what this server counted before its restart, so it counts from zero"
            ),
        }
    }

    /// Copies what changed since the last time. What cannot be written is copied the next time.
    pub async fn write(&self) -> Result<(), sqlx::Error> {
        let changed = self.cache.changed();
        let written = self.copies.write(&changed).await;
        if written.is_err() {
            self.cache.not_copied(changed);
        }
        written
    }

    /// Copies what changed every ten seconds, until `stop`.
    pub async fn keep_up(self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        let mut every = tokio::time::interval(COPY_EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut stop => return,
                _ = every.tick() => if let Err(error) = self.write().await {
                    tracing::debug!(%error, "Could not copy the server's counts to PostgreSQL yet");
                },
            }
        }
    }

    /// The last copy, once nothing on this server counts any more.
    pub async fn write_the_last(&self) {
        let why = match tokio::time::timeout(LAST_COPY_WITHIN, self.write()).await {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.to_string(),
            Err(_) => format!("PostgreSQL did not answer within {LAST_COPY_WITHIN:?}"),
        };
        tracing::warn!(
            why,
            "graceful shutdown: the counts of the last seconds could not be copied to PostgreSQL, so they are lost"
        );
    }
}
