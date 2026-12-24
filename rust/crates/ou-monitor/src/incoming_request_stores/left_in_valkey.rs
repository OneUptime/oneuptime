//! A release up to 18.7 kept the waiting requests in Valkey. Whoever sent one was told that it was
//! received, so what waits there once no worker of that release runs is taken over (#18722).

use super::postgres::LeftRequest;
use super::IncomingRequestPendingStore;
use fred::interfaces::{KeysInterface, LuaInterface};
use ou_cache::{CacheError, ValkeyCacheBackend, WholeValue};
use ou_workers::bullmq_cutover::NodeWorkers;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

/// How the key of a monitor's list starts, which the hash of the monitor's key ends: the ids of the
/// requests, the oldest first.
const LIST_KEY_PREFIX: &str = "incoming-request:pending:";
/// The same for the hash with the requests by their ids, and how often each failed.
const REQUESTS_KEY_PREFIX: &str = "incoming-request:pending-requests:";

/// Takes requests out of a list. One that a server of that release adds meanwhile stays.
const FORGET_LUA: &str = r#"
for _, id in ipairs(ARGV) do
  redis.call('LREM', KEYS[1], 1, id)
  local size = redis.call('HSTRLEN', KEYS[2], id)
  if size > 0 then redis.call('HINCRBY', KEYS[2], 'bytes', -size) end
  redis.call('HDEL', KEYS[2], id, 'failures:' .. id)
end
if redis.call('LLEN', KEYS[1]) == 0 then redis.call('DEL', KEYS[2]) end
return 1"#;

/// The Valkey in which a release before this one may have left requests.
#[derive(Debug, Clone)]
pub(super) struct LeftIn {
    valkey: ValkeyCacheBackend,
    /// Held while a list is taken over, so that this server's jobs do not each hold a connection to
    /// PostgreSQL as they wait for their turn.
    turn: Arc<Mutex<()>>,
}

impl IncomingRequestPendingStore {
    /// Looks for requests in `valkey` too, where a release before this one kept them.
    #[must_use]
    pub fn with_those_left_in(mut self, valkey: ValkeyCacheBackend) -> Self {
        self.left_in = Some(LeftIn {
            valkey,
            turn: Arc::default(),
        });
        self
    }

    /// Takes over what waits in Valkey for any monitor: whether nothing is left there, as a worker
    /// of that release that still runs evaluates it itself. The next check of the heartbeats queues
    /// the jobs. How many requests that release skipped is not said any more, where the monitor's
    /// log had not said it yet.
    ///
    /// # Errors
    ///
    /// When Valkey or PostgreSQL does not answer. What is not taken over is in Valkey still.
    pub async fn take_over_all(&self) -> Result<bool, CacheError> {
        let Some(left_in) = &self.left_in else {
            return Ok(true);
        };
        let valkey = &left_in.valkey;
        if NodeWorkers::on(valkey.clone()).any_server_runs().await? {
            return Ok(false);
        }
        let mut taken_over = 0;
        let lists = valkey.keys_where(|key| key.starts_with(LIST_KEY_PREFIX));
        for list_key in lists.await? {
            taken_over += self.take_over_list(left_in, &list_key).await?;
        }
        if taken_over > 0 {
            tracing::info!(
                requests = taken_over,
                "Incoming requests that waited in Valkey when a release before this one stopped are taken over"
            );
        }
        Ok(true)
    }

    /// Takes over what waits in Valkey for one monitor, by its key's hash: it came before what
    /// waits here, which is evaluated whether this can be done or not.
    pub(crate) async fn take_over_those_of(&self, hash: &str) {
        // One that is away is not waited for.
        let left_in = self.left_in.as_ref();
        let Some(left_in) = left_in.filter(|left_in| !left_in.valkey.is_away()) else {
            return;
        };
        if let Err(error) = self.try_take_over_those_of(left_in, hash).await {
            tracing::warn!(
                %error,
                "Could not look for incoming requests that a release before this one left in Valkey. Those that came since are evaluated without them."
            );
        }
    }

    async fn try_take_over_those_of(&self, left_in: &LeftIn, hash: &str) -> Result<(), CacheError> {
        let valkey = &left_in.valkey;
        let list_key = format!("{LIST_KEY_PREFIX}{hash}");
        let lists: i64 = valkey.client().exists(list_key.as_str()).await?;
        if lists == 0 || NodeWorkers::on(valkey.clone()).any_server_runs().await? {
            return Ok(());
        }
        self.take_over_list(left_in, &list_key).await?;
        Ok(())
    }

    /// Takes over one list: how many requests.
    async fn take_over_list(&self, left_in: &LeftIn, list_key: &str) -> Result<usize, CacheError> {
        let valkey = &left_in.valkey;
        // One server at a time: what another one has taken over may be evaluated by now.
        let _turn_here = left_in.turn.lock().await;
        let _turn = self.lists.turn_to_take_over().await.map_err(refused)?;
        let hash = list_key.strip_prefix(LIST_KEY_PREFIX).unwrap_or(list_key);
        let requests_key = format!("{REQUESTS_KEY_PREFIX}{hash}");
        let Some((WholeValue::List(ids), _)) = valkey.read_whole(list_key).await? else {
            return Ok(0);
        };
        let requests = match valkey.read_whole(&requests_key).await? {
            Some((WholeValue::Hash(requests), _)) => requests,
            _ => HashMap::new(),
        };
        let left: Vec<LeftRequest> = ids
            .iter()
            .filter_map(|id| {
                Some(LeftRequest {
                    id: id.clone(),
                    payload: requests.get(id)?.clone(),
                    failures: requests
                        .get(&format!("failures:{id}"))
                        .map_or(0, |count| count.parse().unwrap_or(0)),
                })
            })
            .collect();
        if !left.is_empty() {
            let put = self.lists.put_before_others(hash, &left);
            put.await.map_err(refused)?;
        }
        let keys = vec![list_key.to_string(), requests_key];
        let _: i64 = valkey
            .client()
            .eval(FORGET_LUA, keys, Vec::from_iter(ids))
            .await?;
        Ok(left.len())
    }
}

fn refused(error: sqlx::Error) -> CacheError {
    CacheError::Backend(format!("PostgreSQL: {error}"))
}
