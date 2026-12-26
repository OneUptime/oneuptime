//! What a server without Valkey holds in its own memory ends with its process. What the next process
//! goes on with is copied to PostgreSQL while it changes (#17579), and all the rest is written down
//! as the server stops (#17582): a restart and an update lose nothing. A server that is killed
//! loses the last seconds of what is copied, and all the rest: after a while it would be wrong.

use std::fmt::Display;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ou_admin::fleet_processes::FLEET_PROCESSES_KEY;
use ou_cache::LocalCacheBackend;
use ou_db_pg::copied_values::PgCopiedValues;
use ou_db_pg::seal::Seal;
use sqlx::PgPool;
use tokio::time::MissedTickBehavior;

/// How often what changed is copied: what a server that is killed loses at most.
const COPY_EVERY: Duration = Duration::from_secs(10);

/// How long the last copy may take while the server stops, and the rest once more.
const WRITTEN_WITHIN: Duration = Duration::from_secs(3);

/// How long what is written down as the server stops must still last.
const WORTH_WRITING_DOWN: Duration = Duration::from_secs(60);

/// How many keys are written down at once.
const WRITTEN_DOWN_AT_ONCE: usize = 500;

/// The copy in PostgreSQL of what a server without Valkey holds in `cache`.
#[derive(Debug, Clone)]
pub struct CacheCopy {
    cache: Arc<LocalCacheBackend>,
    copies: PgCopiedValues,
    seal: Seal,
}

impl CacheCopy {
    pub fn new(cache: Arc<LocalCacheBackend>, pool: PgPool, seal: Seal) -> Self {
        Self {
            cache,
            copies: PgCopiedValues::new(pool),
            seal,
        }
    }

    /// Goes on with what the process before this one left.
    pub async fn take_back(&self) {
        let copied = self.copies.read().await;
        let left = self.copies.take_what_was_left(&self.seal).await;
        let mut taken = 0;
        for keys in [copied, left] {
            match keys {
                Ok(keys) => taken += self.cache.take_back(keys),
                Err(error) => tracing::error!(
                    %error,
                    "Could not read what this server held in its memory before its restart, so it starts without it"
                ),
            }
        }
        // What a Valkey holds is older from here on.
        if let Err(error) = self.copies.is_of_no_valkey().await {
            tracing::error!(%error, "Could not note that this server has no Valkey");
        }
        tracing::debug!(
            taken,
            "this server goes on with what the one before it held"
        );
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

    /// The last copy, once nothing on this server counts any more, and then the rest of what it
    /// holds.
    pub async fn write_the_last(&self) {
        if let Err(why) = in_time(self.write()).await {
            tracing::warn!(
                why,
                "graceful shutdown: what this server counted in the last seconds, and what it holds in its memory alone, could not be written to PostgreSQL, so it is lost"
            );
            return;
        }
        if let Err(why) = in_time(self.write_the_rest_down()).await {
            tracing::warn!(
                why,
                "graceful shutdown: not all this server holds in its memory alone could be written to PostgreSQL, so some of it is lost"
            );
        }
    }

    /// Writes down what no copy is kept of, first what lasts longest.
    async fn write_the_rest_down(&self) -> Result<(), sqlx::Error> {
        self.copies.forget_what_was_left().await?;
        let mut keys = self.cache.without_a_copy(WORTH_WRITING_DOWN);
        // Those of this process that run.
        keys.retain(|key| key != FLEET_PROCESSES_KEY);
        for (part, keys) in keys.chunks(WRITTEN_DOWN_AT_ONCE).enumerate() {
            let held = self.cache.written(keys.to_vec());
            self.copies.leave(part, held, &self.seal).await?;
        }
        Ok(())
    }
}

/// `writing`, or why it did not end well and in time.
pub(crate) async fn in_time<E: Display>(
    writing: impl Future<Output = Result<(), E>>,
) -> Result<(), String> {
    match tokio::time::timeout(WRITTEN_WITHIN, writing).await {
        Ok(written) => written.map_err(|error| error.to_string()),
        Err(_) => Err(format!(
            "PostgreSQL did not answer within {WRITTEN_WITHIN:?}"
        )),
    }
}
