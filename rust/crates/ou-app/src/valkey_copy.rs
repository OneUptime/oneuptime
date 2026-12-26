//! A server with a Valkey counts there, and a copy of that is kept in PostgreSQL, as one without
//! keeps it of its own memory ([`cache_copy`](crate::cache_copy)). So a Valkey that starts empty
//! goes on with what it held, a server whose settings name none any more goes on with it too, and
//! what was counted meanwhile is handed over when there is a Valkey again (#18704).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, CopiedKey, CopiedValue, ValkeyCacheBackend,
};
use ou_db_pg::copied_values::{PgCopiedValues, COPIED_FROM_KEY};
use ou_db_pg::seal::Seal;
use parking_lot::Mutex;
use sqlx::PgPool;
use tokio::time::Instant;

use crate::cache_copy::in_time;
use crate::kept_keys::copied_keys_start;

/// How often one of the servers copies what the Valkey holds: what a Valkey that is emptied loses
/// at most.
const COPY_EVERY: Duration = Duration::from_secs(60);

/// How many times as long as a copy takes it is at least until the next.
const RESTS_FOR: u32 = 50;

/// The turn of the server that copies, and how long it holds it: a server that is killed meanwhile
/// holds up the others no longer.
const TURN_KEY: &str = "oneuptime-counts-copy-turn";
const TURN_LASTS: Duration = Duration::from_secs(10 * 60);

/// How many keys are copied at most, and how many of them at once.
const COPIED_AT_MOST: usize = 100_000;
const COPIED_AT_ONCE: usize = 500;

/// Which of the kinds of [`copied_keys_start`] the key is of.
fn kind_of(key: &str) -> Option<usize> {
    copied_keys_start().position(|start| key.starts_with(start))
}

/// What a copy is kept of, of all that `valkey` holds.
pub async fn copied_keys_in(valkey: &ValkeyCacheBackend) -> Result<Vec<String>, CacheError> {
    valkey.keys_where(|key| kind_of(key).is_some()).await
}

/// The first `at_most` of `keys`, those of the kinds there are fewest of first: what was taken in
/// once already are the many.
fn few_of_a_kind_first(mut keys: Vec<String>, at_most: usize) -> Vec<String> {
    let mut there_are: HashMap<Option<usize>, usize> = HashMap::new();
    for key in &keys {
        *there_are.entry(kind_of(key)).or_default() += 1;
    }
    keys.sort_by_cached_key(|key| there_are.get(&kind_of(key)).copied());
    keys.truncate(at_most);
    keys
}

/// The copy in PostgreSQL of what the server counts in `valkey`.
#[derive(Debug, Clone)]
pub struct ValkeyCopy {
    valkey: Arc<ValkeyCacheBackend>,
    copies: PgCopiedValues,
    seal: Seal,
    /// The mark that this Valkey and the copy had last.
    mark: Arc<Mutex<Option<String>>>,
}

impl ValkeyCopy {
    pub fn new(valkey: Arc<ValkeyCacheBackend>, pool: PgPool, seal: Seal) -> Self {
        Self {
            valkey,
            copies: PgCopiedValues::new(pool),
            seal,
            mark: Arc::new(Mutex::new(None)),
        }
    }

    /// Goes on in this Valkey with what was counted in another one, or without any. What cannot be
    /// handed over now is with the first copy.
    pub async fn take_back(&self) {
        if let Err(error) = self.go_on().await {
            tracing::error!(
                %error,
                "Could not hand over to Valkey yet what this server counted without it"
            );
        }
    }

    async fn go_on(&self) -> Result<(), CacheError> {
        let (mark, handed_over) = self.copies.go_on_in(&self.valkey, &self.seal).await?;
        *self.mark.lock() = Some(mark);
        if handed_over > 0 {
            tracing::info!(
                handed_over,
                "Valkey has what this server counted without it"
            );
        }
        Ok(())
    }

    /// Whether the copy is this Valkey's. A Valkey that started empty since is given back what it
    /// held; a copy that was made of another one by now, or of a server without any, is left alone.
    async fn is_of_this_valkey(&self) -> Result<bool, CacheError> {
        let copied_from = self.copies.copied_from().await.map_err(refused)?;
        let there = self.valkey.get(COPIED_FROM_KEY).await?;
        let known = self.mark.lock().clone();
        if there.is_some() && there == copied_from {
            *self.mark.lock() = there;
            return Ok(true);
        }
        let is_due = known.is_none() || (there.is_none() && known == copied_from);
        if is_due {
            self.go_on().await?;
        }
        Ok(is_due)
    }

    /// Brings the copy up to date.
    pub async fn write(&self) -> Result<(), CacheError> {
        if !self.is_of_this_valkey().await? {
            return Ok(());
        }
        let mark = self.mark.lock().clone();
        let before = self.copies.state().await.map_err(refused)?;
        let keys = copied_keys_in(&self.valkey).await?;
        let are_all = keys.len() <= COPIED_AT_MOST;
        let keys = few_of_a_kind_first(keys, COPIED_AT_MOST);
        for keys in keys.chunks(COPIED_AT_ONCE) {
            let mut changed = self.valkey.copied(keys.to_vec()).await?;
            changed.retain(|copy| {
                let state = before.get(&copy.key);
                let is_said = |value: &CopiedValue| state.is_some_and(|state| state.says(value));
                !copy.value.as_ref().is_some_and(is_said)
            });
            self.copies.write(&changed).await.map_err(refused)?;
        }
        // One that was emptied meanwhile shows less than it held.
        if are_all && self.valkey.get(COPIED_FROM_KEY).await? == mark {
            let there: HashSet<String> = keys.into_iter().collect();
            let gone = before.into_keys().filter(|key| !there.contains(key));
            let gone: Vec<CopiedKey> = gone.map(|key| CopiedKey { key, value: None }).collect();
            self.copies.write(&gone).await.map_err(refused)?;
        }
        Ok(())
    }

    /// Copies what was counted in this Valkey, once, for a server that goes on without it.
    pub async fn write_for_a_server_without_it(&self) {
        if let Err(error) = self.write_once().await {
            tracing::error!(
                %error,
                "Could not read all that was counted in the Valkey that an earlier server left running, so this one starts without it"
            );
        }
    }

    async fn write_once(&self) -> Result<(), CacheError> {
        let there = self.valkey.get(COPIED_FROM_KEY).await?;
        let copied_from = self.copies.copied_from().await.map_err(refused)?;
        // One that was copied, and not by the last server, is older than the copy.
        if there.is_some() && there != copied_from {
            return Ok(());
        }
        self.write().await
    }

    /// Brings the copy up to date every minute, in turn with the other servers, until `stop`.
    pub async fn keep_up(self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(COPY_EVERY) => if let Err(error) = self.write_in_turn().await {
                    tracing::debug!(%error, "Could not copy Valkey's counts to PostgreSQL yet");
                },
            }
        }
    }

    async fn write_in_turn(&self) -> Result<(), CacheError> {
        let turn = self
            .valkey
            .set_if_absent(TURN_KEY, "1".to_string(), TURN_LASTS);
        if !turn.await? {
            return Ok(());
        }
        let started = Instant::now();
        let written = self.write().await;
        // A little less than until a server looks again.
        let rests_for = started.elapsed().saturating_mul(RESTS_FOR);
        let rests_for = rests_for.max(COPY_EVERY * 9 / 10);
        self.valkey
            .set(TURN_KEY, "1".to_string(), rests_for)
            .await?;
        written
    }

    /// The last copy, once nothing on this server counts any more: the next one may have no Valkey.
    pub async fn write_the_last(&self) {
        if let Err(why) = in_time(self.write()).await {
            tracing::info!(
                why,
                "graceful shutdown: what was counted in Valkey in the last minute is not in PostgreSQL"
            );
        }
    }
}

fn refused(error: sqlx::Error) -> CacheError {
    CacheError::Backend(format!("PostgreSQL: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_too_many_keys_the_kinds_with_few_are_copied() {
        let starts: Vec<&str> = copied_keys_start().take(2).collect();
        let many = (0..5).map(|number| format!("{}-{number}", starts[0]));
        let few = format!("{}-1", starts[1]);
        let keys: Vec<String> = many.chain([few.clone()]).collect();
        let copied = few_of_a_kind_first(keys.clone(), 3);
        assert_eq!(copied.len(), 3);
        assert_eq!(copied[0], few);
        assert_eq!(few_of_a_kind_first(keys, 10).len(), 6);
        assert_eq!(kind_of("somebody-elses-key"), None);
    }
}
