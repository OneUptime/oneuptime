//! Takes the jobs a Node.js release left in one of its BullMQ queues out of Valkey, each by one
//! server.
//!
//! A job first moves, in one step, from where BullMQ keeps it to a set of this server's own
//! beside it; once it is in PostgreSQL's queue it is deleted. What a server that stopped in
//! between left in that set is taken up again a minute later.

use chrono::{DateTime, Utc};
use fred::clients::Client;
use fred::error::Error as ValkeyError;
use fred::interfaces::LuaInterface;
use serde_json::Value;

/// What BullMQ names its keys with where a server sets nothing else, as Node.js releases do not.
pub(super) const BULLMQ_PREFIX: &str = "bull";

/// How many places of a list are looked at in one step.
const PLACES_AT_ONCE: usize = 100;

/// How long after a server took a job another one takes it up again.
const TAKEN_UP_AGAIN_AFTER_MS: i64 = 60_000;

/// BullMQ orders the jobs of its `delayed` set by the millisecond they are due at times this, and
/// a counter.
const DELAYED_SCORE_PER_MS: i64 = 0x1000;

/// Moves jobs from KEYS[1], a list with its oldest job at the end or a sorted set, to KEYS[2],
/// the set of those taken.
///
/// ARGV: `list` or `sorted`; the time; how many places are passed over, and how many looked at
/// after them; the highest score taken from a sorted set; what a job's own key begins with; `1`
/// where a job whose lock is held is left.
///
/// Answers how many places it looked at, how many of them it left as they are, and the ids of the
/// jobs it took. A schedule's next run is left: it is taken over with the schedule. So is a marker of
/// older releases of BullMQ, and the job that wakes a sleeping workflow run up: sleeping runs are
/// woken up from PostgreSQL as well.
const TAKE_SCRIPT: &str = r"
local is_list, passed, at_once = ARGV[1] == 'list', tonumber(ARGV[3]), tonumber(ARGV[4])
local ids
if is_list then
  ids = redis.call('LRANGE', KEYS[1], -passed - at_once, -passed - 1)
else
  ids = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', ARGV[5], 'LIMIT', passed, at_once)
end
local left, answer = 0, { tostring(#ids), '0' }
for place = 1, #ids do
  local id = is_list and ids[#ids + 1 - place] or ids[place]
  if string.sub(id, 1, 7) == 'repeat:' or string.sub(id, 1, 2) == '0:'
    or string.find(id, '-resume-', 1, true)
    or (ARGV[7] == '1' and redis.call('EXISTS', ARGV[6] .. id .. ':lock') == 1) then
    left = left + 1
  else
    if is_list then
      redis.call('LREM', KEYS[1], -1, id)
    else
      redis.call('ZREM', KEYS[1], id)
    end
    redis.call('ZADD', KEYS[2], ARGV[2], id)
    answer[#answer + 1] = id
  end
end
answer[2] = tostring(left)
return answer
";

const READ_SCRIPT: &str = "return redis.call('HMGET', KEYS[1], 'name', 'data', 'timestamp')";

/// Deletes a job (KEYS[2] and its log, KEYS[3]) that is in PostgreSQL's queue now and no longer in
/// the set of those taken (KEYS[1]), and what keeps a second job of its kind out while it waits:
/// a Node.js server that still runs could add none for its record otherwise.
const FORGET_SCRIPT: &str = r"
local only_one = redis.call('HGET', KEYS[2], 'deid')
if only_one and redis.call('GET', ARGV[2] .. only_one) == ARGV[1] then
  redis.call('DEL', ARGV[2] .. only_one)
end
redis.call('DEL', KEYS[2], KEYS[3])
return redis.call('ZREM', KEYS[1], ARGV[1])
";

/// Where a queue of BullMQ keeps jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// Those a server took and did not come to the end with.
    Taken,
    Waiting,
    /// Those of a queue somebody paused.
    Paused,
    /// Those that wait in the order of their priority.
    Prioritized,
    /// Those that wait for their time, once it has come: a job run again after a failure, and the
    /// follow-up job of a record whose create a server is still at work on.
    Due,
    /// Those a worker took and has let go of since: it is gone.
    Abandoned,
    /// Those that failed and were kept in BullMQ's `failed` set until retried
    /// (such as `AuditLogWrite` entries when ClickHouse refused inserts, `#21809`).
    Failed,
}

impl Place {
    fn key(self) -> &'static str {
        match self {
            Self::Taken => "handover",
            Self::Waiting => "wait",
            Self::Paused => "paused",
            Self::Prioritized => "prioritized",
            Self::Due => "delayed",
            Self::Abandoned => "active",
            Self::Failed => "failed",
        }
    }

    fn is_list(self) -> bool {
        matches!(self, Self::Waiting | Self::Paused | Self::Abandoned)
    }

    /// The highest score of a sorted set's jobs that are taken at `now`.
    fn highest_score(self, now: DateTime<Utc>) -> String {
        let now = now.timestamp_millis();
        match self {
            Self::Taken => now.saturating_sub(TAKEN_UP_AGAIN_AFTER_MS).to_string(),
            Self::Due => now
                .saturating_add(1)
                .saturating_mul(DELAYED_SCORE_PER_MS)
                .saturating_sub(1)
                .to_string(),
            _ => "+inf".to_string(),
        }
    }
}

/// A job as BullMQ keeps it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct NodeJob {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) data: Value,
    /// When it was added.
    pub(super) added_at: DateTime<Utc>,
}

/// One queue of a Node.js release.
#[derive(Debug, Clone, Copy)]
pub(super) struct NodeQueue<'a> {
    pub(super) client: &'a Client,
    pub(super) prefix: &'a str,
    pub(super) name: &'a str,
}

impl NodeQueue<'_> {
    pub(super) fn key(&self, of: &str) -> String {
        format!("{}:{}:{of}", self.prefix, self.name)
    }

    /// Whether a Node.js release ever used this queue in this Valkey (or left
    /// retriable failed jobs in its `failed` set).
    pub(super) async fn is_known(&self) -> Result<bool, ValkeyError> {
        Ok(self.exists(self.key("meta")).await? || self.exists(self.key("failed")).await?)
    }

    /// Whether the job `id` is there, wherever it is.
    pub(super) async fn has(&self, id: &str) -> Result<bool, ValkeyError> {
        self.exists(self.key(id)).await
    }

    async fn exists(&self, key: String) -> Result<bool, ValkeyError> {
        let exists: i64 = self
            .client
            .eval(
                "return redis.call('EXISTS', KEYS[1])",
                vec![key],
                Vec::<String>::new(),
            )
            .await?;
        Ok(exists == 1)
    }

    /// Takes the next jobs of `place`, passing over the first `passed` that were left there.
    /// Answers the ids taken, how many were left, and whether there may be more.
    pub(super) async fn take(
        &self,
        place: Place,
        passed: usize,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, usize, bool), ValkeyError> {
        let mut answer: Vec<String> = self
            .client
            .eval(
                TAKE_SCRIPT,
                vec![self.key(place.key()), self.key(Place::Taken.key())],
                vec![
                    if place.is_list() { "list" } else { "sorted" }.to_string(),
                    now.timestamp_millis().to_string(),
                    passed.to_string(),
                    PLACES_AT_ONCE.to_string(),
                    place.highest_score(now),
                    self.key(""),
                    u8::from(place == Place::Abandoned).to_string(),
                ],
            )
            .await?;
        let ids = answer.split_off(answer.len().min(2));
        let mut counts = answer.iter().map(|count| count.parse().unwrap_or(0));
        let looked_at: usize = counts.next().unwrap_or(0);
        let left = counts.next().unwrap_or(0);
        Ok((ids, left, looked_at == PLACES_AT_ONCE))
    }

    /// The job `id`; `Err` with why it cannot be read, `Ok(None)` when it is gone.
    pub(super) async fn read(
        &self,
        id: &str,
    ) -> Result<Option<Result<NodeJob, String>>, ValkeyError> {
        let [name, data, added_at]: [Option<String>; 3] = self
            .client
            .eval::<Vec<Option<String>>, _, _, _>(
                READ_SCRIPT,
                vec![self.key(id)],
                Vec::<String>::new(),
            )
            .await?
            .try_into()
            .unwrap_or_default();
        let (Some(name), Some(data)) = (name, data) else {
            return Ok(None);
        };
        let added_at = added_at
            .and_then(|at| at.parse().ok())
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or_else(Utc::now);
        Ok(Some(
            serde_json::from_str(&data)
                .map(|data| NodeJob {
                    id: id.to_string(),
                    name,
                    data,
                    added_at,
                })
                .map_err(|error| error.to_string()),
        ))
    }

    /// Deletes the job `id`, which is in PostgreSQL's queue now.
    pub(super) async fn forget(&self, id: &str) -> Result<(), ValkeyError> {
        let _: i64 = self
            .client
            .eval(
                FORGET_SCRIPT,
                vec![
                    self.key(Place::Taken.key()),
                    self.key(id),
                    self.key(&format!("{id}:logs")),
                ],
                vec![id.to_string(), self.key("de:")],
            )
            .await?;
        Ok(())
    }

    /// Leaves the job `id` in Valkey as it is, for a person to look at: it is not tried again.
    pub(super) async fn give_up(&self, id: &str) -> Result<(), ValkeyError> {
        let _: i64 = self
            .client
            .eval(
                "return redis.call('ZREM', KEYS[1], ARGV[1])",
                vec![self.key(Place::Taken.key())],
                vec![id.to_string()],
            )
            .await?;
        Ok(())
    }
}
