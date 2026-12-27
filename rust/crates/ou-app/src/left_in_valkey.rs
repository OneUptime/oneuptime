//! What a release of OneUptime up to 18.7 kept in Valkey alone, and this one keeps in PostgreSQL
//! on every server (#18722): the values [`KEPT_IN_POSTGRES`] names, the approvals that workflows
//! wait for, and the requests to Incoming Request monitors that wait for their turn. Each is moved
//! once. From then on a Valkey that is emptied, evicts what it holds, is away or is taken out of
//! the settings takes none of them along.
//!
//! While a server of such a release still runs beside this one, as during a rolling update, both
//! go by what Valkey holds, so that what one of them claims or says once the other knows. As soon
//! as none does, a value is moved before it is asked for here. So nothing has to wait for the rest,
//! which is moved behind that.
//!
//! A server whose settings name no Valkey does the same with the one that such a release left
//! running beside it (#18704): Docker Compose does not stop the container of a service that a new
//! file no longer starts.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_admin::fleet_processes::{fleet_of, summarize, FLEET_PROCESSES_KEY, SOURCE_FLEET};
use ou_cache::{
    is_in_namespace, AtomicCacheBackend, CacheBackend, CacheError, CacheMode, CacheStructures,
    KeptSets, KeptStore, ValkeyCacheBackend, ValkeyTimeouts, WholeValue, FOR_GOOD,
};
use ou_config::EnvSource;
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::node_takeover::{is_marked, taken_over_at, NODE_CACHE_MOVED};
use ou_monitor::incoming_request_stores::{IncomingRequestPendingStore, PendingRequestLimits};
use ou_runtime::StartupGate;
use ou_telemetry::openstack_log_defaults;
use ou_telemetry_jobs::rum::tombstone::ERASED_SESSIONS_NAMESPACE;
use ou_workers::bullmq_cutover::NodeWorkers;
use ou_workers::executors::data_migration_markers::record_marker;
use ou_workflow::approval_storage::{
    list_key, request_key, StoredApproval, CACHE_NAMESPACE as APPROVALS_NAMESPACE,
};
use ou_workflow::{
    ApprovalRecord, ApprovalStorage, PgApprovalStorage, ValkeyApprovalStorage, WorkflowError,
};
use parking_lot::Mutex;
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::kept_keys::KEPT_IN_POSTGRES;

/// The first release that keeps all this in PostgreSQL: its first two numbers.
const SINCE_RELEASE: (u64, u64) = (18, 8);

/// The roles of the processes that are listed with the servers and read no Valkey: an old probe
/// may run for years.
const WITHOUT_A_VALKEY: [&str; 2] = ["probe", "runner"];

/// How often a server looks whether the ones of older releases have stopped.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Under this the first server that finds that they have says so to the others of its release,
/// which then go by PostgreSQL from the same moment on.
const NONE_RUNS_KEY: &str = "oneuptime-kept-values-move";

/// Long enough for each of them to have looked itself.
const SAID_FOR: Duration = Duration::from_secs(60);

/// What the server's container reaches Compose's own Valkey by: the name of its service, and the
/// one that had before 13.0.0. With the dot at its end a name is looked up as it is, so never that
/// of another Valkey in the network the machine is in.
pub const BUNDLED_VALKEY_HOSTS: [&str; 2] = ["valkey.", "redis."];

/// How long a server without a Valkey looks for one that was left running, at each start: it answers
/// at once, and longer than this takes only a network that answers for no name.
const LOOKED_FOR: Duration = Duration::from_secs(5);

/// What Valkey goes on holding once PostgreSQL has it, for an older release that comes back in a
/// rollback: without the first it would give a project OpenStack's log filters again that somebody
/// deleted, and without the second go on with a recording that was erased. Neither is ever taken
/// back, so what is there still is no less true later.
const STAY_FOR_A_ROLLBACK: [&str; 2] = [
    openstack_log_defaults::CACHE_NAMESPACE,
    ERASED_SESSIONS_NAMESPACE,
];

/// How far the move is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// A server of an older release may run: Valkey holds the values for both.
    Shared,
    /// None does. PostgreSQL holds them, but for those that are not moved yet.
    Moving,
    /// PostgreSQL holds them all.
    Moved,
}

/// The values that an older release kept in Valkey alone, wherever they are now.
#[derive(Debug)]
pub struct LeftInValkey {
    valkey: ValkeyCacheBackend,
    kept: PgKeptValues,
    approvals: PgApprovalStorage,
    requests: IncomingRequestPendingStore,
    pool: PgPool,
    /// The release this server runs.
    release: String,
    /// Whether the server's settings name this Valkey. If not, the server goes on by PostgreSQL
    /// alone while it is away.
    is_the_servers: bool,
    is_begun: OnceCell<()>,
    stage: Mutex<Stage>,
}

impl LeftInValkey {
    /// Those in `valkey`, which go to `kept`, and to the approvals and the waiting requests of the
    /// database behind `pool`.
    pub fn new(
        valkey: ValkeyCacheBackend,
        kept: PgKeptValues,
        pool: PgPool,
        release: String,
    ) -> Self {
        Self {
            kept,
            approvals: PgApprovalStorage::new(pool.clone()),
            requests: IncomingRequestPendingStore::postgres(
                pool.clone(),
                PendingRequestLimits::default(),
            )
            .with_those_left_in(valkey.clone()),
            valkey,
            pool,
            release,
            is_the_servers: true,
            is_begun: OnceCell::new(),
            stage: Mutex::new(Stage::Shared),
        }
    }

    /// The same, for a Valkey that runs beside a server whose settings name none.
    #[must_use]
    pub fn beside_a_server(mut self) -> Self {
        self.is_the_servers = false;
        self
    }

    /// The Valkey, when the server's settings do not name it.
    pub fn found_running(&self) -> Option<Arc<ValkeyCacheBackend>> {
        (!self.is_the_servers).then(|| Arc::new(self.valkey.clone()))
    }

    /// The requests to Incoming Request monitors that wait for their turn. A job that works through
    /// a monitor's list has what waits in this Valkey first.
    pub fn waiting_requests(&self) -> IncomingRequestPendingStore {
        self.requests.clone()
    }

    /// Whether the value of `key` is asked for and written in PostgreSQL now, and not in Valkey.
    async fn is_in_postgres(&self, key: &str) -> Result<bool, CacheError> {
        match self.is_moved_now(key).await {
            Err(error) if !self.is_the_servers => {
                tracing::debug!(%error, "the Valkey of an earlier release does not answer");
                Ok(true)
            }
            is_moved => is_moved,
        }
    }

    async fn is_moved_now(&self, key: &str) -> Result<bool, CacheError> {
        let mut stage = self.stage().await?;
        if stage == Stage::Shared && self.valkey.get(NONE_RUNS_KEY).await?.is_some() {
            stage = self.is_at(Stage::Moving);
        }
        if stage == Stage::Moving {
            self.move_over(key).await?;
        }
        Ok(stage != Stage::Shared)
    }

    /// Where the value of `key` is now.
    async fn store_of(&self, key: &str) -> Result<&dyn KeptStore, CacheError> {
        Ok(if self.is_in_postgres(key).await? {
            &self.kept as &dyn KeptStore
        } else {
            &self.valkey as &dyn KeptStore
        })
    }

    fn is_at(&self, stage: Stage) -> Stage {
        *self.stage.lock() = stage;
        stage
    }

    /// How far the move is, which is found out the first time.
    async fn stage(&self) -> Result<Stage, CacheError> {
        self.is_begun
            .get_or_try_init(|| async {
                self.is_at(self.first_stage().await?);
                Ok::<_, CacheError>(())
            })
            .await?;
        Ok(*self.stage.lock())
    }

    async fn first_stage(&self) -> Result<Stage, CacheError> {
        if taken_over_at(&self.pool).await.map_err(refused)?.is_none() {
            // This release made the database, so an older one kept nothing for it.
            return Ok(Stage::Moved);
        }
        let looked = self.look().await;
        // What was moved once is there, whether Valkey answers or not.
        if looked.is_err() && self.was_moved().await? {
            return Ok(Stage::Moved);
        }
        Ok(looked.unwrap_or(Stage::Shared))
    }

    /// Looks for servers of an older release, and says it to the others of this one when none runs.
    async fn look(&self) -> Result<Stage, CacheError> {
        if self.older_server_runs().await? {
            return Ok(Stage::Shared);
        }
        self.valkey
            .set(NONE_RUNS_KEY, "1".to_string(), SAID_FOR)
            .await?;
        Ok(Stage::Moving)
    }

    /// Whether a server of an older release runs: one is connected for its queues, or said in the
    /// last minutes that it runs, as one does whose queues are in a Valkey of their own.
    async fn older_server_runs(&self) -> Result<bool, CacheError> {
        if NodeWorkers::on(self.valkey.clone())
            .any_server_runs()
            .await?
        {
            return Ok(true);
        }
        let now = Utc::now();
        let entries = self.valkey.hash_entries(FLEET_PROCESSES_KEY).await?;
        let mut servers = fleet_of(&entries, None, Vec::new(), now);
        servers.retain(|process| !WITHOUT_A_VALKEY.contains(&process.role.as_str()));
        let running = summarize(servers, now, SOURCE_FLEET, None).versions;
        let mut releases = running.iter().map(|running| running.version.as_str());
        Ok(releases.any(|release| release != self.release && is_older(release)))
    }

    async fn was_moved(&self) -> Result<bool, CacheError> {
        is_marked(&self.pool, NODE_CACHE_MOVED)
            .await
            .map_err(refused)
    }

    /// Moves what Valkey still holds under `key`: whether there was something. It is deleted there
    /// once PostgreSQL has it, so a server that is killed in between loses nothing, and what was
    /// written there in between is moved too.
    async fn move_over(&self, key: &str) -> Result<bool, CacheError> {
        let stays = STAY_FOR_A_ROLLBACK
            .iter()
            .any(|namespace| is_in_namespace(key, namespace));
        let mut moved = None;
        while let Some((value, left)) = self.valkey.read_whole(key).await? {
            let left = left.unwrap_or(FOR_GOOD);
            match &value {
                // It was just deleted by what was read, so that was not what it holds.
                _ if moved.as_ref() == Some(&value) => break,
                WholeValue::Text(text) => {
                    self.write(key, text, left).await?;
                    if stays {
                        return Ok(true);
                    }
                    self.valkey.delete_if_value(key, text).await?;
                }
                WholeValue::Set(members) => {
                    let members = Vec::from_iter(members.iter().cloned());
                    self.kept.add_members(key, &members, left).await?;
                    if stays {
                        return Ok(true);
                    }
                    self.valkey.set_remove(key, &members).await?;
                }
                _ => break,
            }
            moved = Some(value);
        }
        Ok(moved.is_some())
    }

    /// Writes the text that Valkey holds under `key` to PostgreSQL.
    async fn write(&self, key: &str, text: &str, left: Duration) -> Result<(), CacheError> {
        if !is_in_namespace(key, APPROVALS_NAMESPACE) {
            return self.kept.take_over(key, text, left).await;
        }
        let written = self.approvals.take_over(key, text, left).await;
        written.map_err(|error| CacheError::Backend(error.to_string()))
    }

    /// Moves everything as soon as no server of an older release runs, until this one stops.
    pub async fn finish(self: Arc<Self>, gate: StartupGate) {
        let mut said = String::new();
        while !gate.is_shutting_down() {
            let why_not = match self.move_all(&gate).await {
                Ok(Some(0)) if said.is_empty() => return,
                Ok(Some(moved)) => {
                    tracing::info!(
                        moved,
                        "What a release before this one kept in Valkey alone is in PostgreSQL now, where neither a restart of Valkey nor turning it off loses it"
                    );
                    return;
                }
                Ok(None) => "a server of that release still runs".to_string(),
                Err(error) => error.to_string(),
            };
            // Each reason once: it may last.
            if why_not != said && !gate.is_shutting_down() {
                tracing::warn!(
                    "What a release before this one kept in Valkey alone is not in PostgreSQL yet, so do not turn Valkey off: {why_not}"
                );
                said = why_not;
            }
            tokio::select! {
                () = tokio::time::sleep(LOOK_EVERY) => {}
                () = gate.wait_for_shutdown() => {}
            }
        }
    }

    /// Moves everything: how many keys, or `None` while a server of an older release runs, and
    /// when this one stops before all are moved.
    async fn move_all(&self, gate: &StartupGate) -> Result<Option<usize>, CacheError> {
        let mut stage = self.stage().await?;
        if stage == Stage::Shared {
            stage = self.is_at(self.look().await?);
        }
        if stage == Stage::Moved {
            return Ok(Some(0));
        }
        // Also while an older server still takes requests: its workers may have stopped before it.
        let are_requests_over = self.requests.take_over_all().await?;
        if stage == Stage::Shared || !are_requests_over {
            return Ok(None);
        }
        let mut moved = 0;
        for key in self.valkey.keys_where(is_left).await? {
            if gate.is_shutting_down() {
                return Ok(None);
            }
            moved += usize::from(self.move_over(&key).await?);
        }
        if !self.was_moved().await? {
            record_marker(&self.pool, NODE_CACHE_MOVED, Utc::now())
                .await
                .map_err(refused)?;
        }
        self.is_at(Stage::Moved);
        Ok(Some(moved))
    }
}

/// The Valkey that an earlier server left running on one of `hosts`, with the password and the
/// other settings it was reached with.
pub async fn valkey_left_running(env: &EnvSource, hosts: &[&str]) -> Option<ValkeyCacheBackend> {
    let look = async {
        for host in hosts {
            let mut env = env.clone();
            env.set("VALKEY_HOST", *host);
            let Ok(CacheMode::Valkey { url, tls }) = CacheMode::from_env(&env) else {
                continue;
            };
            let timeouts = ValkeyTimeouts::from_env(&env, &mut Vec::new());
            match ValkeyCacheBackend::connect_with(&url, &tls, timeouts).await {
                Ok(valkey) => {
                    tracing::info!(
                        host,
                        "The Valkey of an earlier OneUptime server still runs: what it holds is taken over"
                    );
                    return Some(valkey);
                }
                // There is none: that is how it should be.
                Err(error) if error.is_away() => {}
                Err(error) => tracing::warn!(
                    host,
                    %error,
                    "The Valkey of an earlier OneUptime server still runs and refuses the connection, so what it holds is not taken over"
                ),
            }
        }
        None
    };
    tokio::time::timeout(LOOKED_FOR, look).await.ok().flatten()
}

/// Whether `key` is one that is moved.
fn is_left(key: &str) -> bool {
    KEPT_IN_POSTGRES
        .iter()
        .chain([&APPROVALS_NAMESPACE])
        .any(|namespace| is_in_namespace(key, namespace))
}

/// Whether `release` is from before [`SINCE_RELEASE`]. One that is no number is not.
fn is_older(release: &str) -> bool {
    let mut numbers = release.split('.').map(|number| number.parse::<u64>().ok());
    let first_two = numbers.next().flatten().zip(numbers.next().flatten());
    first_two.is_some_and(|numbers| numbers < SINCE_RELEASE)
}

fn refused(error: sqlx::Error) -> CacheError {
    CacheError::Backend(format!("PostgreSQL: {error}"))
}

#[async_trait]
impl CacheBackend for LeftInValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.store_of(key).await?.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.store_of(key).await?.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.store_of(key).await?.delete(key).await
    }
}

/// What PostgreSQL's store cannot do with such a value, as counting, is refused while Valkey
/// holds it too.
#[async_trait]
impl AtomicCacheBackend for LeftInValkey {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        self.store_of(key)
            .await?
            .set_if_absent(key, value, ttl)
            .await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.store_of(key).await?.take(key).await
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        self.store_of(key)
            .await?
            .delete_if_value(key, expected)
            .await
    }
}

#[async_trait]
impl KeptSets for LeftInValkey {
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.store_of(key)
            .await?
            .add_members(key, members, ttl)
            .await
    }

    async fn has_member(&self, key: &str, member: &str) -> Result<bool, CacheError> {
        self.store_of(key).await?.has_member(key, member).await
    }

    async fn remove_members(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        self.store_of(key).await?.remove_members(key, members).await
    }

    async fn members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        self.store_of(key).await?.members(key).await
    }
}

/// The approvals that workflows wait for, wherever they are now.
#[derive(Debug)]
pub struct Approvals {
    left: Arc<LeftInValkey>,
    in_valkey: ValkeyApprovalStorage,
}

impl Approvals {
    pub fn new(left: Arc<LeftInValkey>) -> Self {
        Self {
            in_valkey: ValkeyApprovalStorage::new(&left.valkey),
            left,
        }
    }

    /// Where what is kept under `key` is now.
    async fn storage_of(&self, key: &str) -> Result<&dyn ApprovalStorage, WorkflowError> {
        let is_in_postgres = self.left.is_in_postgres(key).await;
        let is_in_postgres =
            is_in_postgres.map_err(|error| WorkflowError::Internal(error.to_string()))?;
        Ok(if is_in_postgres {
            &self.left.approvals as &dyn ApprovalStorage
        } else {
            &self.in_valkey as &dyn ApprovalStorage
        })
    }
}

#[async_trait]
impl ApprovalStorage for Approvals {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        self.storage_of(&request_key(project_id, approval_id))
            .await?
            .get_entry(project_id, approval_id)
            .await
    }

    async fn put_record(
        &self,
        record: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        self.storage_of(&request_key(&record.project_id, &record.approval_id))
            .await?
            .put_record(record, ttl_seconds)
            .await
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected_raw_json: &str,
        next: &ApprovalRecord,
        ttl_seconds: u64,
    ) -> Result<bool, WorkflowError> {
        self.storage_of(&request_key(project_id, approval_id))
            .await?
            .compare_and_swap(
                project_id,
                approval_id,
                expected_raw_json,
                next,
                ttl_seconds,
            )
            .await
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        self.storage_of(&list_key(project_id))
            .await?
            .get_pending_ids(project_id)
            .await
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        approval_id: &str,
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        self.storage_of(&list_key(project_id))
            .await?
            .add_pending_id(project_id, approval_id, ttl_seconds)
            .await
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        approval_ids: &[String],
        ttl_seconds: u64,
    ) -> Result<(), WorkflowError> {
        self.storage_of(&list_key(project_id))
            .await?
            .remove_pending_ids(project_id, approval_ids, ttl_seconds)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_before_18_8_is_an_older_one() {
        for release in ["18.7.6", "18.7.0", "17.12.3", "9.4.1"] {
            assert!(is_older(release), "{release}");
        }
        for release in ["18.8.0", "18.10.2", "19.0.0", "test", "", "18"] {
            assert!(!is_older(release), "{release}");
        }
    }
}
