//! KEEPING ON-CALL USER GROUPS IN STEP WITH WHO IS ON CALL (Node's
//! `WorkspaceUserGroupSync`).
//!
//! A group holds whoever is on call right now in the on-call schedules it
//! follows: the person each schedule's page names as on call now - its
//! roster (`currentUserIdOnRoster`). The people are members of the project
//! only: someone only invited can be on a roster, and nothing of the project
//! reaches them until they join.
//!
//! WHEN A GROUP IS LOOKED AT:
//!
//! - When a schedule's roster changes, the groups that follow the schedule
//!   are due at once ([`request_sync_for_schedules`]): a hand-off, an
//!   override or a skip starting or ending, a layer edited, the schedule
//!   deleted. The worker job (`WorkspaceUserGroup:SyncUserGroups`, every
//!   minute) looks at them then. Node looked at them from the roster refresh
//!   itself, in the background; here they wait for the job's next minute.
//! - When the group is linked, or the schedules it follows change: the
//!   group's hooks make it due, and Connect looks at it at once.
//! - Every [`super::WORKSPACE_USER_GROUP_CHECK_EVERY_MINUTES`]
//!   (`syncDueGroups`): to undo a change made to the group by hand, to pick
//!   up somebody who connected their account, and sooner after the
//!   workspace did not answer.
//!
//! A sync never fails its caller: what stops it is saved on the group
//! (`syncState`) for the schedule's card to say, and it is tried again
//! later. Syncs of one group never overlap: in a process they are chained (a
//! request while one runs runs once more after it), and across processes a
//! lock is taken.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_http_kit::trusting_process_roots;
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use serde_json::Value;
use sqlx::{PgPool, Row};
use tokio::sync::watch;
use uuid::Uuid;

use super::organization;
use super::slack::SlackUserGroups;
use super::teams::MicrosoftTeamsTags;
pub use super::teams::TeamsAppCredentials;
use super::{
    first_chars, iso_time, locale_compare, next_sync_at, read_sync_state, GroupWorkspace, Person,
    Problem, ProviderResult, SyncCache, SyncState, Target, UserGroupError, ONEUPTIME_PRODUCT_NAME,
    WORKSPACE_USER_GROUP_TABLE,
};
use crate::slack::SlackClient;
use crate::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use crate::workspace_connection::read_project_auth;
pub use crate::workspace_connection::ProjectAuth;

/// How many due groups one round of the worker job looks at
/// (`WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE`).
pub const WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE: i64 = 100;

/// The namespace of a group's lock (`mutex:WorkspaceUserGroupSync-<id>`).
const LOCK_NAMESPACE: &str = "WorkspaceUserGroupSync";

/// The most people of a project read for one group
/// (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// Where the name the product goes by comes from
/// (`ProductBrandingText.getProductName`).
#[async_trait]
pub trait ProductNameSource: Send + Sync + fmt::Debug {
    /// The name the installation goes by; none for OneUptime's own.
    async fn product_name(&self) -> Option<String>;
}

/// OneUptime's own name.
#[derive(Debug, Clone, Copy, Default)]
pub struct OneUptimeName;

#[async_trait]
impl ProductNameSource for OneUptimeName {
    async fn product_name(&self) -> Option<String> {
        None
    }
}

/// A schedule a group follows, with who is on call in it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleOnCall {
    /// The schedule.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Who its roster names as on call now; none for nobody.
    pub current_user_id: Option<String>,
}

/// One group, as a sync reads it.
#[derive(Debug, Clone)]
struct GroupRow {
    project_id: String,
    workspace_type: String,
    workspace_group_id: String,
    workspace_team_id: Option<String>,
    name: String,
    handle: Option<String>,
    sync_state: Option<Value>,
}

/// A group's sync chain in this process: which chain it is, whether it is
/// asked for again while it runs, and who waits for it.
#[derive(Debug)]
struct Chain {
    id: u64,
    pending: bool,
    done: watch::Sender<bool>,
}

/// group id -> the chain of syncs running for it in this process.
static CHAINS: LazyLock<Mutex<HashMap<String, Chain>>> = LazyLock::new(Default::default);

/// The id the next chain is known by.
static NEXT_CHAIN: AtomicU64 = AtomicU64::new(1);

/// Ends a group's chain however its future ends - finished, failed or
/// dropped - so nobody waits on a chain that runs no more. Only its own
/// chain: one started for the group since is left as it is.
struct ChainGuard {
    key: String,
    id: u64,
}

impl Drop for ChainGuard {
    fn drop(&mut self) {
        let mut chains = CHAINS.lock();
        if chains
            .get(&self.key)
            .is_some_and(|chain| chain.id == self.id)
        {
            if let Some(chain) = chains.remove(&self.key) {
                let _ = chain.done.send(true);
            }
        }
    }
}

/// The groups that follow any of `schedule_ids` are due now
/// (`WorkspaceUserGroupSync.requestSyncForSchedules`, with
/// `WorkspaceUserGroupService.findIdsFollowingSchedules`): a schedule's
/// roster changed, and the worker job looks at them at its next minute.
/// Never fails: a group it could not mark is looked at at its next check.
pub async fn request_sync_for_schedules(pool: &PgPool, schedule_ids: &[Uuid]) -> u64 {
    if schedule_ids.is_empty() {
        return 0;
    }
    match sqlx::query(
        r#"UPDATE "WorkspaceUserGroup"
           SET "nextSyncAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND ("nextSyncAt" IS NULL OR "nextSyncAt" > NOW())
             AND "_id" IN (
                 SELECT "workspaceUserGroupId"
                 FROM "WorkspaceUserGroupOnCallDutyPolicySchedule"
                 WHERE "onCallDutyPolicyScheduleId" = ANY($1)
             )"#,
    )
    .bind(schedule_ids)
    .execute(pool)
    .await
    {
        Ok(done) => done.rows_affected(),
        Err(err) => {
            tracing::error!(
                error = %err,
                "Could not look at the on-call user groups of changed schedules (they are looked at again by the worker job)."
            );
            0
        }
    }
}

/// The groups that follow any of `schedule_ids`, read as OneUptime
/// (`WorkspaceUserGroupService.findIdsFollowingSchedules`).
pub async fn groups_following_schedules(pool: &PgPool, schedule_ids: &[Uuid]) -> Vec<Uuid> {
    if schedule_ids.is_empty() {
        return Vec::new();
    }
    sqlx::query_scalar(
        r#"SELECT DISTINCT j."workspaceUserGroupId"
           FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" AS j
           JOIN "WorkspaceUserGroup" AS g ON g."_id" = j."workspaceUserGroupId"
           WHERE j."onCallDutyPolicyScheduleId" = ANY($1) AND g."deletedAt" IS NULL"#,
    )
    .bind(schedule_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_else(|err| {
        tracing::error!(
            error = %err,
            "Could not find the on-call user groups of deleted schedules (they are looked at again by the worker job)."
        );
        Vec::new()
    })
}

/// These groups are due now (`WorkspaceUserGroupSync.requestSync`): the
/// worker job looks at them at its next minute. Never fails.
pub async fn request_sync_for_groups(pool: &PgPool, group_ids: &[Uuid]) -> u64 {
    if group_ids.is_empty() {
        return 0;
    }
    match sqlx::query(
        r#"UPDATE "WorkspaceUserGroup"
           SET "nextSyncAt" = NOW()
           WHERE "_id" = ANY($1)
             AND "deletedAt" IS NULL
             AND ("nextSyncAt" IS NULL OR "nextSyncAt" > NOW())"#,
    )
    .bind(group_ids)
    .execute(pool)
    .await
    {
        Ok(done) => done.rows_affected(),
        Err(err) => {
            tracing::error!(error = %err, "Could not ask for on-call user groups to be looked at.");
            0
        }
    }
}

/// Keeps on-call user groups in step (`WorkspaceUserGroupSync`).
#[derive(Clone)]
pub struct WorkspaceUserGroupSync {
    pool: PgPool,
    service: Arc<PgService>,
    http: Client,
    slack: SlackUserGroups,
    teams: MicrosoftTeamsTags,
    teams_client: MicrosoftTeamsClient,
    teams_app: TeamsAppCredentials,
    locks: Semaphore,
    product_name: Arc<dyn ProductNameSource>,
}

impl fmt::Debug for WorkspaceUserGroupSync {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceUserGroupSync")
            .field("slack", &self.slack)
            .field("teams", &self.teams)
            .field("locks", &self.locks)
            .field("product_name", &self.product_name)
            .finish_non_exhaustive()
    }
}

/// The HTTP client the workspaces are asked through: the process's roots
/// trusted, no redirect followed (a token is sent to no other host).
fn workspace_http_client() -> Client {
    trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

impl WorkspaceUserGroupSync {
    /// The groups of `pool`, read and written through `service` (which
    /// decrypts the connections' tokens): Slack at `slack.com`, Microsoft
    /// Teams in the commercial cloud with no app configured, locks of this
    /// process alone, and OneUptime's own name.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        let http = workspace_http_client();
        let teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true);
        let teams_app = TeamsAppCredentials::default();
        Self {
            slack: SlackUserGroups::new(http.clone(), SlackClient::default().api_base_url),
            teams: MicrosoftTeamsTags::new(
                http.clone(),
                teams_client.clone(),
                teams_app.clone(),
                Arc::clone(&service),
            ),
            pool,
            service,
            http,
            teams_client,
            teams_app,
            locks: Semaphore::in_process(),
            product_name: Arc::new(OneUptimeName),
        }
    }

    /// The same, asking Slack's Web API where `slack` does.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_slack(mut self, slack: &SlackClient) -> Self {
        self.slack = SlackUserGroups::new(self.http.clone(), slack.api_base_url.clone());
        self
    }

    /// The same, asking Microsoft Teams in `teams`' cloud with the app `app`.
    #[must_use]
    pub fn with_teams(mut self, teams: MicrosoftTeamsClient, app: TeamsAppCredentials) -> Self {
        self.teams = MicrosoftTeamsTags::new(
            self.http.clone(),
            teams.clone(),
            app.clone(),
            Arc::clone(&self.service),
        );
        self.teams_client = teams;
        self.teams_app = app;
        self
    }

    /// The same, with its groups' locks taken in `locks` (Valkey's, so two
    /// processes never sync one group at once).
    #[must_use]
    pub fn with_locks(mut self, locks: Semaphore) -> Self {
        self.locks = locks;
        self
    }

    /// The same, naming the product as `source` says.
    #[must_use]
    pub fn with_product_name(mut self, source: Arc<dyn ProductNameSource>) -> Self {
        self.product_name = source;
        self
    }

    /// The database.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The records' service.
    pub fn service(&self) -> &Arc<PgService> {
        &self.service
    }

    /// Slack's user groups.
    pub fn slack(&self) -> &SlackUserGroups {
        &self.slack
    }

    /// Microsoft Teams' tags.
    pub fn teams(&self) -> &MicrosoftTeamsTags {
        &self.teams
    }

    /// The Microsoft Teams app this server is configured with.
    #[cfg(any(test, feature = "testkit"))]
    pub fn teams_app(&self) -> &TeamsAppCredentials {
        &self.teams_app
    }

    /// The Microsoft Teams client (its cloud).
    pub fn teams_client(&self) -> &MicrosoftTeamsClient {
        &self.teams_client
    }

    /// The name the product goes by.
    pub async fn product_name(&self) -> String {
        self.product_name
            .product_name()
            .await
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| ONEUPTIME_PRODUCT_NAME.to_string())
    }

    /// The worker job's round (`syncDueGroups`): every group whose next look
    /// is due, oldest first, at most `limit`, those of one project and
    /// workspace sharing what they read. Stops starting groups once
    /// `should_stop` says so. Returns how many were looked at.
    pub async fn sync_due_groups(
        &self,
        limit: i64,
        should_stop: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<u64, DbError> {
        let due = sqlx::query(
            r#"SELECT "_id", "projectId", "workspaceType"
               FROM "WorkspaceUserGroup"
               WHERE "deletedAt" IS NULL
                 AND ("nextSyncAt" IS NULL OR "nextSyncAt" <= $1)
               ORDER BY "nextSyncAt" ASC
               LIMIT $2"#,
        )
        .bind(Utc::now())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;

        let mut rounds: Vec<(String, Vec<Uuid>)> = Vec::new();
        for row in due {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let key = format!(
                "{}:{}",
                row.try_get::<Option<Uuid>, _>("projectId")
                    .ok()
                    .flatten()
                    .map(|project| project.to_string())
                    .unwrap_or_default(),
                row.try_get::<Option<String>, _>("workspaceType")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            );
            match rounds.iter_mut().find(|(round, _)| *round == key) {
                Some((_, ids)) => ids.push(id),
                None => rounds.push((key, vec![id])),
            }
        }

        let mut count = 0u64;
        for (_, group_ids) in rounds {
            if should_stop() {
                break;
            }
            let mut cache = SyncCache::default();
            self.request_sync(&group_ids, &mut cache).await;
            count += group_ids.len() as u64;
        }
        Ok(count)
    }

    /// Looks at these groups now, one after another, sharing what they read
    /// of the workspace (`requestSync`). A group whose sync is running is
    /// looked at once more after it - it may have read who was on call
    /// before the change that asks again. Returns once each has been looked
    /// at; never fails.
    pub async fn request_sync(&self, group_ids: &[Uuid], cache: &mut SyncCache) {
        let mut seen: HashSet<Uuid> = HashSet::new();
        for id in group_ids {
            if seen.insert(*id) {
                self.request_one(id.to_string(), cache).await;
            }
        }
    }

    /// One group, now, waiting for it (`syncNow`): the state its sync saved,
    /// or none when the group is gone. For a person who pressed Try again or
    /// connected a group, and waits to see how it went.
    pub async fn sync_now(&self, group_id: Uuid) -> Option<SyncState> {
        let mut cache = SyncCache::default();
        self.request_sync(&[group_id], &mut cache).await;
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "syncState" FROM "WorkspaceUserGroup" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| tracing::error!(error = %err, "Could not read an on-call user group's sync state."))
        .ok()?;
        read_sync_state(stored.flatten().as_ref())
    }

    async fn request_one(&self, key: String, cache: &mut SyncCache) {
        let id = NEXT_CHAIN.fetch_add(1, AtomicOrdering::Relaxed);
        let waiting = {
            let mut chains = CHAINS.lock();
            match chains.get_mut(&key) {
                Some(chain) => {
                    chain.pending = true;
                    Some(chain.done.subscribe())
                }
                None => {
                    let (done, _) = watch::channel(false);
                    chains.insert(
                        key.clone(),
                        Chain {
                            id,
                            pending: false,
                            done,
                        },
                    );
                    None
                }
            }
        };
        if let Some(mut done) = waiting {
            let _ = done.wait_for(|done| *done).await;
            return;
        }
        // Ends the chain should this future be dropped before it does.
        let _guard = ChainGuard {
            key: key.clone(),
            id,
        };
        let Ok(group_id) = Uuid::parse_str(&key) else {
            return;
        };
        loop {
            if let Err(err) = self.sync_under_lock(group_id, cache).await {
                tracing::error!(
                    group = %key,
                    error = %err,
                    "On-call user group {key} could not be looked at (it is tried again later)."
                );
            }
            // A run asked for after this one read the group: run once more.
            // Decided and ended under the lock, so a request never joins a
            // chain that has ended.
            let mut chains = CHAINS.lock();
            match chains.get_mut(&key) {
                Some(chain) if chain.pending => chain.pending = false,
                _ => {
                    if let Some(chain) = chains.remove(&key) {
                        let _ = chain.done.send(true);
                    }
                    return;
                }
            }
        }
    }

    /// One sync, under the group's lock across processes. When the lock
    /// cannot be had (Valkey away), it goes ahead without one: two syncs of a
    /// group read and write the same, so the worse that happens is a call
    /// made twice.
    async fn sync_under_lock(&self, group_id: Uuid, cache: &mut SyncCache) -> Result<(), DbError> {
        let lock = match self
            .locks
            .lock(LockRequest {
                namespace: LOCK_NAMESPACE.to_string(),
                key: group_id.to_string(),
                lock_timeout: Some(Duration::from_millis(120_000)),
                acquire_timeout: Some(Duration::from_millis(60_000)),
                retry_interval: Some(Duration::from_millis(250)),
                ..LockRequest::default()
            })
            .await
        {
            Ok(lock) => Some(lock),
            Err(err) => {
                tracing::debug!(group = %group_id, error = %err, "Looking at on-call user group {group_id} without its lock.");
                None
            }
        };
        let result = self.sync_once(group_id, cache).await;
        if let Some(lock) = lock {
            if let Err(err) = self.locks.release(&lock).await {
                tracing::error!(error = %err, "Could not give back an on-call user group's lock.");
            }
        }
        result
    }

    async fn read_group(&self, group_id: Uuid) -> Result<Option<GroupRow>, DbError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "workspaceType", "workspaceGroupId", "workspaceTeamId",
                      "name", "handle", "syncState"
               FROM "WorkspaceUserGroup"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(row.map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            GroupRow {
                project_id: row
                    .try_get::<Option<Uuid>, _>("projectId")
                    .ok()
                    .flatten()
                    .map(|project| project.to_string())
                    .unwrap_or_default(),
                workspace_type: text("workspaceType"),
                workspace_group_id: text("workspaceGroupId"),
                workspace_team_id: Some(text("workspaceTeamId")).filter(|team| !team.is_empty()),
                name: text("name"),
                handle: Some(text("handle")).filter(|handle| !handle.is_empty()),
                sync_state: row.try_get::<Option<Value>, _>("syncState").ok().flatten(),
            }
        }))
    }

    /// The schedules a group follows, with who is on call in each now.
    pub async fn schedules_of(&self, group_id: Uuid) -> Result<Vec<ScheduleOnCall>, DbError> {
        let rows = sqlx::query(
            r#"SELECT s."_id", s."name", s."currentUserIdOnRoster"
               FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" AS j
               JOIN "OnCallDutyPolicySchedule" AS s ON s."_id" = j."onCallDutyPolicyScheduleId"
               WHERE j."workspaceUserGroupId" = $1 AND s."deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                Some(ScheduleOnCall {
                    id: row.try_get::<Uuid, _>("_id").ok()?.to_string(),
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    current_user_id: row
                        .try_get::<Option<Uuid>, _>("currentUserIdOnRoster")
                        .ok()
                        .flatten()
                        .map(|user| user.to_string()),
                })
            })
            .collect())
    }

    /// ONE SYNC: who is on call in the group's schedules, found in the
    /// workspace and put in the group, and how it went saved on the group.
    async fn sync_once(&self, group_id: Uuid, cache: &mut SyncCache) -> Result<(), DbError> {
        let Some(group) = self.read_group(group_id).await? else {
            return Ok(());
        };
        if group.project_id.is_empty() || group.workspace_type.is_empty() {
            return Ok(());
        }
        // A workspace no provider keeps groups in is not connected.
        let workspace = GroupWorkspace::parse(&group.workspace_type);
        let schedules = self.schedules_of(group_id).await?;

        // Its last schedule was deleted: OneUptime stops keeping the group
        // in step, and leaves it in the workspace as it is - as unlinking it
        // would.
        if schedules.is_empty() {
            if let Some(table) = find_table(WORKSPACE_USER_GROUP_TABLE) {
                self.service
                    .delete_one_by_id(table, group_id, false, &InteractionProps::root())
                    .await?;
            }
            return Ok(());
        }

        let previous = read_sync_state(group.sync_state.as_ref());
        let now = Utc::now();
        let (people, project_auth) = match workspace {
            Some(workspace) => (
                self.people_on_call(&group.project_id, workspace, &schedules)
                    .await?,
                self.project_auth(&group.project_id, workspace).await?,
            ),
            None => (Vec::new(), None),
        };

        let mut result: Option<ProviderResult> = None;
        let mut retry_after: Option<u64> = None;
        let mut slack_workspace_to_keep: Option<String> = None;
        let connected = workspace.zip(project_auth.filter(|auth| !auth.auth_token.is_empty()));
        let state = match connected {
            None => keep(
                previous.as_ref(),
                UserGroupError::new(Problem::NotConnected),
                now,
            ),
            Some((workspace, auth)) => {
                // Slack: the workspace the group is in when it does not say -
                // the project's own, or, for OneUptime installed for a whole
                // Enterprise organization, its default workspace: never the
                // organization's own id, which no workspace call takes.
                let workspace_project_id = match workspace {
                    GroupWorkspace::Slack => {
                        if organization::is_organization(&auth.misc_data) {
                            let base_url = self.slack.api_base_url();
                            let slack_client = SlackClient::new(
                                base_url,
                                base_url.starts_with("https://slack.com/"),
                            );
                            if let Ok(project_uuid) = Uuid::parse_str(&group.project_id) {
                                organization::get_of_connection(
                                    &self.pool,
                                    &slack_client,
                                    project_uuid,
                                    &auth.workspace_project_id,
                                    &auth.auth_token,
                                    &auth.misc_data,
                                    false,
                                )
                                .await
                                .and_then(|org| org.default_workspace_id)
                                .unwrap_or_default()
                            } else {
                                organization::workspace_id_for_calls(
                                    &auth.misc_data,
                                    &auth.workspace_project_id,
                                )
                            }
                        } else {
                            organization::workspace_id_for_calls(
                                &auth.misc_data,
                                &auth.workspace_project_id,
                            )
                        }
                    }
                    GroupWorkspace::MicrosoftTeams => auth.workspace_project_id.clone(),
                };
                let target = Target {
                    project_id: group.project_id.clone(),
                    auth_token: auth.auth_token.clone(),
                    workspace_project_id: workspace_project_id.clone(),
                    workspace_group_id: group.workspace_group_id.clone(),
                    workspace_team_id: group.workspace_team_id.clone(),
                    name: group.name.clone(),
                };
                let synced = match workspace {
                    GroupWorkspace::Slack => {
                        self.slack
                            .sync(&target, &people, previous.as_ref(), cache)
                            .await
                    }
                    GroupWorkspace::MicrosoftTeams => {
                        let connection = auth.teams_connection(&group.project_id);
                        let product_name = self.product_name().await;
                        self.teams
                            .sync(
                                &target,
                                &connection,
                                &people,
                                previous.as_ref(),
                                cache,
                                &product_name,
                            )
                            .await
                    }
                };
                match synced {
                    Ok(synced) => {
                        let state = SyncState {
                            members: synced.members.clone(),
                            left_out: synced.left_out.clone(),
                            is_turned_off: synced.is_turned_off,
                            problem: synced.problem,
                            problem_detail: None,
                            checked_at: iso_time(now),
                        };
                        // A Slack group linked before its project moved to
                        // its Enterprise organization's installation says no
                        // workspace: it was found in the default one, and
                        // keeps it once in step there.
                        if workspace == GroupWorkspace::Slack
                            && group.workspace_team_id.is_none()
                            && !workspace_project_id.is_empty()
                            && organization::is_organization(&auth.misc_data)
                        {
                            slack_workspace_to_keep = Some(workspace_project_id);
                        }
                        result = Some(synced);
                        state
                    }
                    Err(err) => {
                        retry_after = err.retry_after_seconds;
                        keep(previous.as_ref(), err, now)
                    }
                }
            }
        };

        let next = next_sync_at(now, state.problem, retry_after);
        let in_step = result.is_some() && Problem::is_in_step(state.problem);
        let new_name = result
            .as_ref()
            .and_then(|result| result.name.clone())
            .filter(|name| !name.is_empty() && *name != group.name)
            .map(|name| first_chars(&name, 100));
        let new_handle = result
            .as_ref()
            .and_then(|result| result.handle.clone())
            .filter(|handle| *handle != group.handle)
            .map(|handle| handle.map(|handle| first_chars(&handle, 100)));
        let new_group_id = result
            .as_ref()
            .and_then(|result| result.workspace_group_id.clone())
            .filter(|id| !id.is_empty() && *id != group.workspace_group_id);

        sqlx::query(
            r#"UPDATE "WorkspaceUserGroup"
               SET "syncState" = $2,
                   "nextSyncAt" = $3,
                   "syncedAt" = CASE WHEN $4 THEN $5 ELSE "syncedAt" END,
                   "workspaceTeamId" = CASE WHEN $4 AND $6::text IS NOT NULL THEN $6 ELSE "workspaceTeamId" END,
                   "name" = COALESCE($7, "name"),
                   "handle" = CASE WHEN $8 THEN $9 ELSE "handle" END,
                   "workspaceGroupId" = COALESCE($10, "workspaceGroupId"),
                   "updatedAt" = $5,
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(group_id)
        .bind(state.to_json())
        .bind(next)
        .bind(in_step)
        .bind(now)
        .bind(slack_workspace_to_keep)
        .bind(new_name)
        .bind(new_handle.is_some())
        .bind(new_handle.flatten())
        .bind(new_group_id)
        .execute(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(())
    }

    /// Whoever is on call in the schedules now, once each, in the order of
    /// the schedules' names: each with their OneUptime email address and the
    /// workspace account they connected, to be found by
    /// (`getPeopleOnCall`). Members of the project only: someone only invited
    /// can be on a roster, and nothing of the project reaches them until they
    /// join - a group pings whoever is in it. Nothing pages them, so the
    /// group holds nobody for that turn, as it holds nobody for someone who
    /// has left the project.
    pub async fn people_on_call(
        &self,
        project_id: &str,
        workspace: GroupWorkspace,
        schedules: &[ScheduleOnCall],
    ) -> Result<Vec<Person>, DbError> {
        let mut ordered: Vec<&ScheduleOnCall> = schedules.iter().collect();
        ordered.sort_by(|a, b| locale_compare(&a.name, &b.name));
        let mut on_call: Vec<Uuid> = Vec::new();
        for schedule in ordered {
            let Some(user_id) = schedule
                .current_user_id
                .as_deref()
                .and_then(|user| Uuid::parse_str(user).ok())
            else {
                continue;
            };
            if !on_call.contains(&user_id) {
                on_call.push(user_id);
            }
        }
        let Ok(project) = Uuid::parse_str(project_id) else {
            return Ok(Vec::new());
        };
        if on_call.is_empty() {
            return Ok(Vec::new());
        }
        let members: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(&on_call)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        let members: HashSet<Uuid> = members.into_iter().flatten().collect();
        let user_ids: Vec<Uuid> = on_call
            .into_iter()
            .filter(|user| members.contains(user))
            .collect();
        if user_ids.is_empty() {
            return Ok(Vec::new());
        }
        let emails: HashMap<Uuid, String> = sqlx::query(
            r#"SELECT "_id", "email" FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL LIMIT $2"#,
        )
        .bind(&user_ids)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        .into_iter()
        .filter_map(|row| {
            Some((
                row.try_get::<Uuid, _>("_id").ok()?,
                row.try_get::<Option<String>, _>("email").ok().flatten().unwrap_or_default(),
            ))
        })
        .collect();
        let mut connections: HashMap<Uuid, String> = HashMap::new();
        for row in sqlx::query(
            r#"SELECT "userId", "workspaceUserId" FROM "WorkspaceUserAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "userId" = ANY($3)
                 AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project)
        .bind(workspace.as_str())
        .bind(&user_ids)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        {
            let (Ok(Some(user)), Ok(Some(workspace_user))) = (
                row.try_get::<Option<Uuid>, _>("userId"),
                row.try_get::<Option<String>, _>("workspaceUserId"),
            ) else {
                continue;
            };
            if !workspace_user.is_empty() {
                connections.entry(user).or_insert(workspace_user);
            }
        }
        Ok(user_ids
            .into_iter()
            .map(|user| Person {
                user_id: user.to_string(),
                email: emails.get(&user).cloned().unwrap_or_default(),
                connected_workspace_user_id: connections.get(&user).cloned(),
            })
            .collect())
    }

    /// The project's connection to `workspace`, its token decrypted - the
    /// newest (`getProjectAuth`); none when there is none.
    pub async fn project_auth(
        &self,
        project_id: &str,
        workspace: GroupWorkspace,
    ) -> Result<Option<ProjectAuth>, DbError> {
        read_project_auth(&self.service, project_id, workspace.as_str()).await
    }
}

/// What a sync that did not get through leaves (`keep`): the group as the
/// last one left it (who it holds, whether it is off), with what stopped
/// this one.
fn keep(previous: Option<&SyncState>, error: UserGroupError, now: DateTime<Utc>) -> SyncState {
    SyncState {
        members: previous
            .map(|state| state.members.clone())
            .unwrap_or_default(),
        left_out: previous
            .map(|state| state.left_out.clone())
            .unwrap_or_default(),
        is_turned_off: previous.is_some_and(|state| state.is_turned_off),
        problem: Some(error.problem),
        problem_detail: error.detail.filter(|detail| !detail.is_empty()),
        checked_at: iso_time(now),
    }
}

#[cfg(test)]
mod tests {
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};

    use super::*;
    use crate::workspace_user_groups::{LeftOut, LeftOutReason, Member};

    #[test]
    fn a_sync_that_did_not_get_through_keeps_the_group_as_it_was() {
        let previous = SyncState {
            members: vec![Member {
                user_id: "u1".into(),
                workspace_user_id: "U1".into(),
            }],
            left_out: vec![LeftOut {
                user_id: "u2".into(),
                reason: LeftOutReason::NotFound,
            }],
            is_turned_off: true,
            problem: None,
            problem_detail: None,
            checked_at: "then".into(),
        };
        let now = Utc::now();
        let kept = keep(
            Some(&previous),
            UserGroupError::with_detail(Problem::Refused, "invalid_users"),
            now,
        );
        assert_eq!(kept.members, previous.members);
        assert_eq!(kept.left_out, previous.left_out);
        assert!(kept.is_turned_off);
        assert_eq!(kept.problem, Some(Problem::Refused));
        assert_eq!(kept.problem_detail.as_deref(), Some("invalid_users"));
        assert_eq!(kept.checked_at, iso_time(now));
        let fresh = keep(None, UserGroupError::new(Problem::NotConnected), now);
        assert!(fresh.members.is_empty() && !fresh.is_turned_off);
        assert_eq!(fresh.problem_detail, None);
    }

    #[tokio::test]
    async fn people_on_call_ignores_links_with_a_creator() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let team = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'UserGroups', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("ug-{}", project.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'OnCall', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team)
        .bind(project)
        .bind(format!("team-{}", team.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, true, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let sync = WorkspaceUserGroupSync::new(pool, service);
        let schedules = vec![
            ScheduleOnCall {
                id: Uuid::new_v4().to_string(),
                name: "Alpha".into(),
                current_user_id: Some(typed_user.to_string()),
            },
            ScheduleOnCall {
                id: Uuid::new_v4().to_string(),
                name: "Beta".into(),
                current_user_id: Some(signed_user.to_string()),
            },
        ];
        let people = sync
            .people_on_call(&project.to_string(), GroupWorkspace::Slack, &schedules)
            .await?;
        assert_eq!(people.len(), 2);
        let typed = people
            .iter()
            .find(|person| person.user_id == typed_user.to_string())
            .ok_or("typed user missing")?;
        let signed = people
            .iter()
            .find(|person| person.user_id == signed_user.to_string())
            .ok_or("signed user missing")?;
        assert_eq!(typed.connected_workspace_user_id, None);
        assert_eq!(
            signed.connected_workspace_user_id.as_deref(),
            Some("U_SIGNED")
        );
        Ok(())
    }
}
