//! A change to the session lengths, for the people signed in now (Node's
//! `GlobalConfigService.applySessionLengthsChange` and `UserSessionService.endSessionsPastLengths`).
//!
//! When a master admin saves the session lengths (Admin Dashboard > Settings > Session Length),
//! core's `GlobalConfig` hooks have every server read them again. Then every session they have
//! already ended is ended at once, as a renewal would have ended it: revoked with its reason
//! ("Session length reached", "Idle timeout reached") through the service, so its live updates
//! end on every server, its timeout is in the audit log, and a list of sessions shows it ended
//! rather than waiting for its next use. Only a length that is set ends anything, and each is
//! reckoned by the database's clock, which keeps the sessions' own times.
//!
//! What the Admin Dashboard is told before it saves - how many people the change signs out
//! ([`crate::pg_governance::PgGovernanceStore::preview_session_length_with_lengths`]) - counts
//! the sessions these same conditions select.
//!
//! A failure to end them never fails the change: those sessions are refused at their next request
//! and refresh all the same, as both ask the lengths.

use crate::session_length::{PgSessionLengthStore, SessionLengthsLoader};
use async_trait::async_trait;
use ou_auth::session_length::{SessionEndReason, SessionLengths, SESSION_LENGTH_SETTING_COLUMNS};
use ou_db_pg::{
    find_table, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnUpdate,
    PgHookRegistry, PgRow, PgService, UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// How many sessions are ended in one go (`SESSIONS_ENDED_PER_BATCH`).
pub const SESSIONS_ENDED_PER_BATCH: usize = 500;

/// The most batches one pass of a condition runs, so it always stops (`MAX_SESSION_END_BATCHES`).
pub const MAX_SESSION_END_BATCHES: usize = 1000;

/// The sessions still on: not revoked, and with a refresh token that has not run out
/// (`getLiveSessionsQuery`).
pub const LIVE_SESSIONS_SQL: &str =
    r#""deletedAt" IS NULL AND "isRevoked" = false AND "refreshTokenExpiresAt" > NOW()"#;

/// What is logged when the sessions past changed lengths could not be ended.
pub const SESSIONS_NOT_ENDED_MESSAGE: &str = "GlobalConfigService: the session lengths changed, but the sessions past them could not be ended now; each is refused at its next request instead.";

/// Why they could not be on a service that reads no PostgreSQL.
const NO_POOL: &str = "the service has no PostgreSQL pool to read the sessions from";

/// Why they could not be on a server that keeps no sessions.
const NO_SESSIONS: &str = "this server keeps no sessions";

/// What is logged once sessions past changed lengths were ended.
pub fn sessions_ended_message(ended: usize) -> String {
    format!(
        "GlobalConfigService: the session lengths changed; {ended} session(s) past them were ended."
    )
}

/// One way the session lengths end a session (`PastLengthCondition`): its kind of sign-in's
/// session length passed since it signed in, or its idle timeout passed since its person was
/// last active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastLengthCondition {
    /// Whether it holds the sessions that signed in through SSO, or every other.
    pub is_sso_sign_in: bool,
    /// What it ends them for.
    pub reason: SessionEndReason,
    /// How many minutes it gives them.
    pub minutes: i64,
}

impl PastLengthCondition {
    /// The condition as SQL over `"UserSession"`, its minutes bound as `$<placeholder>`
    /// (`getPastLengthSql`). Whether a session signed in through SSO is what it was made with
    /// (`additionalInfo.isGlobalLogin` false); one never active since it signed in was last
    /// active then.
    pub fn sql(self, placeholder: usize) -> String {
        let kind = if self.is_sso_sign_in {
            r#"("additionalInfo" ->> 'isGlobalLogin') = 'false'"#
        } else {
            r#"("additionalInfo" ->> 'isGlobalLogin') IS DISTINCT FROM 'false'"#
        };
        let since = match self.reason {
            SessionEndReason::LengthReached => r#""createdAt""#,
            SessionEndReason::Inactive => r#"COALESCE("lastActiveAt", "createdAt")"#,
        };
        format!("{kind} AND {since} <= NOW() - make_interval(mins => ${placeholder}::int)")
    }

    /// Its minutes, as the database's `make_interval` takes them.
    pub fn bound_minutes(self) -> i32 {
        i32::try_from(self.minutes).unwrap_or(i32::MAX)
    }
}

/// The conditions under which `lengths` end a session, one for each length that is set: every
/// sign-in's before SSO sign-ins', and each kind's length before its idle timeout
/// (`getPastLengthConditions`).
pub fn past_length_conditions(lengths: &SessionLengths) -> Vec<PastLengthCondition> {
    let mut conditions = Vec::new();
    for (is_sso_sign_in, rule) in [(false, lengths.standard), (true, lengths.sso)] {
        let set = [
            (SessionEndReason::LengthReached, rule.length_in_minutes),
            (SessionEndReason::Inactive, rule.idle_timeout_in_minutes),
        ];
        for (reason, minutes) in set {
            if let Some(minutes) = minutes {
                conditions.push(PastLengthCondition {
                    is_sso_sign_in,
                    reason,
                    minutes,
                });
            }
        }
    }
    conditions
}

/// Whether a write sets any of the session lengths' columns (`writesSessionLengths`).
pub fn writes_session_lengths(data: &PgRow) -> bool {
    SESSION_LENGTH_SETTING_COLUMNS
        .iter()
        .any(|column| data.contains_key(*column))
}

/// How many sessions a pass ends at a time, and in how many goes at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEndBatches {
    /// How many sessions one go ends.
    pub per_batch: usize,
    /// How many goes each condition is given.
    pub max_batches: usize,
}

impl Default for SessionEndBatches {
    /// Node's: [`SESSIONS_ENDED_PER_BATCH`] in each of [`MAX_SESSION_END_BATCHES`] goes.
    fn default() -> Self {
        Self {
            per_batch: SESSIONS_ENDED_PER_BATCH,
            max_batches: MAX_SESSION_END_BATCHES,
        }
    }
}

fn database_error(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// Ends, at once, every live session `lengths` have already ended, each revoked with its reason
/// through `service` - so its live updates end on every server and its timeout is in the audit
/// log - and read from `pool` by the database's clock, in `batches`. Returns how many it ended
/// (`endSessionsPastLengths`).
pub async fn end_sessions_past_lengths(
    service: &PgService,
    pool: &PgPool,
    lengths: &SessionLengths,
    batches: SessionEndBatches,
) -> Result<usize, DbError> {
    let mut ended = 0;
    for condition in past_length_conditions(lengths) {
        ended += end_sessions_where(service, pool, condition, batches).await?;
    }
    Ok(ended)
}

/// Ends the live sessions `condition` holds, a batch at a time (`endSessionsWhere`,
/// `endSessionsSelectedBy`).
async fn end_sessions_where(
    service: &PgService,
    pool: &PgPool,
    condition: PastLengthCondition,
    batches: SessionEndBatches,
) -> Result<usize, DbError> {
    let table = find_table("UserSession").ok_or(DbError::Database(NO_SESSIONS.to_string()))?;
    let per_batch = batches.per_batch;
    let select = format!(
        r#"SELECT "_id" FROM "UserSession" WHERE {LIVE_SESSIONS_SQL} AND {} LIMIT {per_batch}"#,
        condition.sql(1)
    );
    let mut ended = 0;
    for _ in 0..batches.max_batches {
        let session_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(select.as_str()))
            .bind(condition.bound_minutes())
            .fetch_all(pool)
            .await
            .map_err(database_error)?;
        if session_ids.is_empty() {
            return Ok(ended);
        }
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": session_ids }),
            ),
            ("isRevoked".to_string(), Value::Bool(false)),
        ]);
        let data = Map::from_iter([
            ("isRevoked".to_string(), Value::Bool(true)),
            (
                "revokedAt".to_string(),
                json!(chrono::Utc::now().to_rfc3339()),
            ),
            (
                "revokedReason".to_string(),
                json!(condition.reason.revoked_reason()),
            ),
        ]);
        let mut revoke = UpdateBy::new(query, data, InteractionProps::root());
        revoke.limit = u32::try_from(per_batch).unwrap_or(u32::MAX);
        service.update_by(table, revoke).await?;
        ended += session_ids.len();
        if session_ids.len() < per_batch {
            return Ok(ended);
        }
    }
    let max_batches = batches.max_batches;
    tracing::warn!("UserSessionService: stopped ending sessions past their length after {max_batches} batches; the rest are refused at their next refresh.");
    Ok(ended)
}

/// The lengths as they are saved now, and the sessions past them ended.
async fn end_sessions_past_saved_lengths(service: &PgService) -> Result<usize, String> {
    let pool = service.primary_pool().ok_or(NO_POOL)?;
    let lengths = PgSessionLengthStore::new(pool.clone())
        .load_lengths()
        .await?;
    let batches = SessionEndBatches::default();
    let ended = end_sessions_past_lengths(service, pool, &lengths, batches).await;
    ended.map_err(|err| err.to_string())
}

/// `GlobalConfig`'s hooks for a change of the session lengths: once a write of them is saved,
/// the sessions past them are ended. They run after core's own, which have every server read the
/// lengths again. They never fail the write, which is saved.
#[derive(Debug)]
pub struct SessionLengthChangeHooks;

#[async_trait]
impl ModelHooks for SessionLengthChangeHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if !writes_session_lengths(&on_update.update_by.data) {
            return Ok(());
        }
        match end_sessions_past_saved_lengths(ctx.service).await {
            Ok(0) => {}
            Ok(ended) => tracing::info!("{}", sessions_ended_message(ended)),
            Err(error) => tracing::error!(%error, "{SESSIONS_NOT_ENDED_MESSAGE}"),
        }
        Ok(())
    }
}

/// Registers [`SessionLengthChangeHooks`] on `GlobalConfig`, after core's own.
pub fn register_session_length_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("GlobalConfig", Arc::new(SessionLengthChangeHooks))
}
