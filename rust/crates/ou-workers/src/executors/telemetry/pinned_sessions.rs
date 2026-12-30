//! What a pin keeps of a session replay past its retention: copies of its chunks and its header.
//! `Rum:MaterializePinnedSessions` makes them, and `Rum:ReconcilePinnedCopies` holds them to
//! their pin for as long as it stands. Also the clean-up of the files of recordings that nothing
//! keeps any more, a part of `Rum:EnforceProductAnalyticsRetention`.
//!
//! - ClickHouse deletes a copy on the date it carries, which comes after the pin's end
//!   ([`pinned_copies_kept_until`]). Every hour each pinned recording is held to that date again:
//!   what carries another, because the end of the pin was changed, a chunk came late or the
//!   visitor came back, is copied once more.
//! - Erasure outranks a pin. Whether a recording was erased is asked before and after each copy,
//!   and nothing is written while nobody can tell (#16363).
//! - A pin that has ended is removed. Copies without a pin are deleted, and the recording goes
//!   back to its ordinary retention, which its other chunks tell. The mark
//!   `replay:pin:reverted:<project>:<session>` keeps later runs from asking ClickHouse for the
//!   same deletes while it works on them.
//! - A pin of a recording without a header or without chunks keeps nothing, and is removed before
//!   it is copied.

use super::product_analytics_and_rum::{
    clickhouse_ddl_client_and_settings, is_session_erased, replay_notes,
};
use super::*;
use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::{
    decode_session_replay_blob_segment, delete_session_replay_blobs, failed, ExecutorDeps,
};
use crate::rotation::{order_for_rotation, read_cursor, RotationRun};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::BlobError;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, SettingValue, Statement};
use ou_telemetry::pinned_replays::pinned_copies_kept_until;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// Maximum unmaterialized pins processed per `Rum:MaterializePinnedSessions` run
/// (Node's `MAX_PINS_PER_RUN`).
const MAX_PINS_PER_RUN: i64 = 100;

/// The job that holds the copies to their pins.
const RECONCILE_PINNED_COPIES_JOB: &str = "Rum:ReconcilePinnedCopies";

/// How long `replay:pin:reverted:<projectId>:<sessionId>` is kept (24 hours,
/// matching Node's `REVERTED_PIN_MARKER_TTL_SECONDS`).
const REVERTED_PIN_MARKER_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Batch size for ClickHouse/Postgres liveness lookups during blob retention sweep.
const BLOB_RETENTION_BATCH_SIZE: usize = 500;

/// The two tables of a recording, its chunks and its header, each with the columns that tell the
/// rows of one session apart. Of the rows that have them in common, the pages read the newest.
const RECORDING_TABLES: [(&str, &str); 2] = [
    ("RumSessionChunkV1", "tabId, chunkIndex"),
    ("RumSessionV1", "sessionId"),
];

/// Key suppressing duplicate hourly reverts while an async ClickHouse
/// `ALTER DELETE` mutation is still in flight (`getRevertedPinMarkerKey`).
pub(super) fn reverted_pin_marker_key(project_id: &str, session_id: &str) -> String {
    format!("replay:pin:reverted:{project_id}:{session_id}")
}

/// Best-effort set of the 24h revert marker (`markSessionReverted`).
pub(super) async fn mark_session_reverted(deps: &ExecutorDeps, project_id: &str, session_id: &str) {
    let key = reverted_pin_marker_key(project_id, session_id);
    let set = replay_notes(deps)
        .set(&key, "1".to_string(), REVERTED_PIN_MARKER_TTL)
        .await;
    if let Err(err) = set {
        tracing::warn!(
            project_id,
            session = session_id,
            "Rum:ReconcilePinnedCopies: could not record revert marker: {err}"
        );
    }
}

/// Best-effort check of the 24h revert marker (`wasSessionRecentlyReverted`).
pub(super) async fn was_session_recently_reverted(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> bool {
    let key = reverted_pin_marker_key(project_id, session_id);
    matches!(replay_notes(deps).get(&key).await, Ok(Some(_)))
}

/// A session with a pin, or with copies that one made.
#[derive(Debug)]
struct PinnedSession {
    project_id: Uuid,
    app_id: Uuid,
    session_id: String,
}

impl PinnedSession {
    /// Where it comes in the order the job goes through them.
    fn key(&self) -> String {
        format!("{}/{}/{}", self.project_id, self.app_id, self.session_id)
    }
}

/// Its pin.
#[derive(Debug)]
struct Pin {
    id: Uuid,
    expires_at: Option<DateTime<Utc>>,
    materialized_at: Option<DateTime<Utc>>,
}

/// The pin that `session` has now.
async fn pin_of(pool: &sqlx::PgPool, session: &PinnedSession) -> Result<Option<Pin>, String> {
    type PinRow = (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
    let pin: Option<PinRow> = sqlx::query_as(
        r#"SELECT "_id", "expiresAt", "materializedAt"
           FROM "RumSessionPin"
           WHERE "projectId" = $1 AND "rumApplicationId" = $2 AND "sessionId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(session.project_id)
    .bind(session.app_id)
    .bind(&session.session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(pin.map(|(id, expires_at, materialized_at)| Pin {
        id,
        expires_at,
        materialized_at,
    }))
}

async fn delete_pin_row(pool: &sqlx::PgPool, pin_id: Uuid) -> Result<(), String> {
    sqlx::query(r#"DELETE FROM "RumSessionPin" WHERE "_id" = $1"#)
        .bind(pin_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn pinned_query_settings(max_execution_time_secs: u32) -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(max_execution_time_secs),
        ..QuerySettings::default()
    }
}

#[derive(Debug, Deserialize)]
struct RowCount {
    cnt: u64,
}

/// ClickHouse as the jobs of the pins use it.
struct PinnedChContext {
    ch: ClickHouseClient,
    ddl_ch: ClickHouseClient,
    ddl_settings: QuerySettings,
    cluster_clause: String,
}

impl PinnedChContext {
    async fn new(deps: &ExecutorDeps, base: &ClickHouseClient) -> Result<Self, HandlerError> {
        let ch = base.reading_from_primary();
        let (ddl_ch, ddl_settings) =
            clickhouse_ddl_client_and_settings(base, &deps.env).map_err(HandlerError::Failed)?;
        let cluster_clause = clickhouse_on_cluster_clause(deps, &ch).await;
        Ok(Self {
            ch,
            ddl_ch,
            ddl_settings,
            cluster_clause,
        })
    }

    /// ` FROM` the rows of `session` in `table`.
    fn rows_of(&self, table: &str, session: &PinnedSession) -> Statement {
        let mut stmt = Statement::from_sql(" FROM ");
        stmt.push_identifier(self.ch.database());
        stmt.push_sql(&format!(".{table} WHERE projectId = "));
        stmt.push_param(ChParamType::String, session.project_id.to_string());
        stmt.push_sql(" AND rumApplicationId = ");
        stmt.push_param(ChParamType::String, session.app_id.to_string());
        stmt.push_sql(" AND sessionId = ");
        stmt.push_param(ChParamType::String, session.session_id.as_str());
        stmt
    }

    /// The rows a statement reads.
    async fn read<T: for<'de> Deserialize<'de>>(&self, stmt: &Statement) -> Result<Vec<T>, String> {
        self.ch
            .query_statement_rows(stmt, &pinned_query_settings(15))
            .await
            .map_err(|err| err.to_string())
    }

    /// How many rows there are ` FROM` something.
    async fn count(&self, from: &Statement) -> Result<u64, String> {
        let mut stmt = Statement::from_sql("SELECT count() AS cnt");
        stmt.append(from);
        let rows = self.read::<RowCount>(&stmt).await?;
        Ok(rows.first().map_or(0, |row| row.cnt))
    }

    /// Writes `rows` of `table` once more, newer than they were and kept until `kept_until`, in
    /// Unix seconds, as copies of a pin or as rows without one. Answered when the table of their
    /// shard has them, so an erasure that begins afterwards deletes them too.
    ///
    /// The conditions stay inside `rows`: beside the new values, ClickHouse would test those in
    /// place of the columns (#12559).
    async fn write_again(
        &self,
        table: &str,
        rows: &Statement,
        is_pinned_copy: bool,
        kept_until: i64,
    ) -> Result<(), String> {
        let mut stmt = Statement::from_sql("INSERT INTO ");
        stmt.push_identifier(self.ch.database());
        stmt.push_sql(&format!(
            ".{table} SELECT * REPLACE (greatest(version + 1, toUInt64({})) AS version, \
             {is_pinned_copy} AS isPinnedCopy, toDateTime({kept_until}) AS retentionDate) FROM (",
            Utc::now().timestamp_millis()
        ));
        stmt.append(rows);
        stmt.push_sql(")");
        let settings = QuerySettings::default()
            .with_additional("distributed_foreground_insert", SettingValue::Int(1));
        self.ch
            .execute_statement(&stmt, &settings)
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Asks ClickHouse to delete the rows of `session`, or its pinned copies only. It does so
    /// afterwards.
    async fn delete_rows(
        &self,
        session: &PinnedSession,
        are_copies_only: bool,
    ) -> Result<(), String> {
        for (table, _) in RECORDING_TABLES {
            let mut stmt = Statement::from_sql("ALTER TABLE ");
            stmt.push_identifier(self.ch.database());
            stmt.push_sql(&format!(
                ".{table}Local{} DELETE WHERE projectId = ",
                self.cluster_clause
            ));
            stmt.push_param(ChParamType::String, session.project_id.to_string());
            stmt.push_sql(" AND sessionId = ");
            stmt.push_param(ChParamType::String, session.session_id.as_str());
            if are_copies_only {
                stmt.push_sql(" AND rumApplicationId = ");
                stmt.push_param(ChParamType::String, session.app_id.to_string());
                stmt.push_sql(" AND isPinnedCopy = true");
            }
            self.ddl_ch
                .execute_statement(&stmt, &self.ddl_settings)
                .await
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    /// Has the recording of `session` kept until `kept_until`, in Unix seconds: each of its
    /// chunks, and its header, is copied when its newest row goes before that, or is a copy with
    /// another date. It may be the only row there is, an earlier copy; what was recorded and
    /// stays longer is left as it is. Whether anything was copied.
    async fn keep_until(&self, session: &PinnedSession, kept_until: i64) -> Result<bool, String> {
        let mut is_copied = false;
        for (table, columns) in RECORDING_TABLES {
            let rows = self.rows_of(table, session);
            let mut to_copy = Statement::from_sql(format!("SELECT {columns}, max(version)"));
            to_copy.append(&rows);
            to_copy.push_sql(&format!(
                " GROUP BY {columns} HAVING argMax(retentionDate, version) < toDateTime({kept_until}) \
                 OR (argMax(isPinnedCopy, version) \
                     AND argMax(retentionDate, version) > toDateTime({kept_until}))"
            ));
            let mut from = Statement::from_sql(" FROM (");
            from.append(&to_copy);
            from.push_sql(")");
            if self.count(&from).await? == 0 {
                continue;
            }
            let mut newest = Statement::from_sql("SELECT *");
            newest.append(&rows);
            newest.push_sql(&format!(" AND ({columns}, version) GLOBAL IN ("));
            newest.append(&to_copy);
            newest.push_sql(")");
            self.write_again(table, &newest, true, kept_until).await?;
            is_copied = true;
        }
        Ok(is_copied)
    }
}

/// Deletes the files of a recording. One that stays behind is found by
/// [`cleanup_expired_session_replay_blobs`].
async fn delete_files(deps: &ExecutorDeps, session: &PinnedSession) -> Result<(), String> {
    if let Some(blob_store) = deps.effective_blob_store()? {
        let _ = delete_session_replay_blobs(
            &blob_store,
            &session.project_id.to_string(),
            std::slice::from_ref(&session.session_id),
        )
        .await;
    }
    Ok(())
}

/// What became of the copies of a pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Some were made.
    Copied,
    /// The recording is kept as long as the pin says already.
    AsItWas,
    /// The recording was erased, and its pin is removed.
    Erased,
}

/// Has the recording of `session` kept for as long as its pin says ([`PinnedChContext::keep_until`]).
/// Whether it was erased is asked before anything is copied and once more afterwards: an erasure
/// that began in between did not see the copies (#16363).
async fn keep_for_pin(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext,
    session: &PinnedSession,
    pin_id: Uuid,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Kept, String> {
    let project_id = session.project_id.to_string();
    if is_session_erased(deps, &project_id, &session.session_id).await? {
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(Kept::Erased);
    }
    let kept_until = pinned_copies_kept_until(expires_at);
    if !ch_ctx.keep_until(session, kept_until).await? {
        return Ok(Kept::AsItWas);
    }
    if is_session_erased(deps, &project_id, &session.session_id).await? {
        ch_ctx.delete_rows(session, false).await?;
        delete_files(deps, session).await?;
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(Kept::Erased);
    }
    Ok(Kept::Copied)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MaterializePinOutcome {
    Materialized,
    Deferred,
    ErasedRemoved,
    EmptyRemoved,
}

#[derive(Debug, Deserialize)]
struct FinalizedCheck {
    fin: u8,
}

/// A pin whose recording is not copied yet.
struct PendingPin {
    id: Uuid,
    session: PinnedSession,
    expires_at: Option<DateTime<Utc>>,
}

async fn materialize_single_pin(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext,
    pin: &PendingPin,
) -> Result<MaterializePinOutcome, String> {
    // The newest header: a recording without one is gone, and one that still runs is copied when
    // it is over.
    let mut header = Statement::from_sql("SELECT toUInt8(isFinalized) AS fin");
    header.append(&ch_ctx.rows_of("RumSessionV1", &pin.session));
    header.push_sql(" AND retentionDate >= now() ORDER BY version DESC LIMIT 1");
    let headers = ch_ctx.read::<FinalizedCheck>(&header).await?;
    match headers.first() {
        None => {
            delete_pin_row(&deps.pool, pin.id).await?;
            return Ok(MaterializePinOutcome::EmptyRemoved);
        }
        Some(header) if header.fin == 0 => return Ok(MaterializePinOutcome::Deferred),
        Some(_) => {}
    }

    let mut chunks = ch_ctx.rows_of("RumSessionChunkV1", &pin.session);
    chunks.push_sql(" AND retentionDate >= now()");
    if ch_ctx.count(&chunks).await? == 0 {
        delete_pin_row(&deps.pool, pin.id).await?;
        return Ok(MaterializePinOutcome::EmptyRemoved);
    }

    if keep_for_pin(deps, ch_ctx, &pin.session, pin.id, pin.expires_at).await? == Kept::Erased {
        return Ok(MaterializePinOutcome::ErasedRemoved);
    }

    // A revert from before this pin no longer stands for the copies there are now.
    let project_id = pin.session.project_id.to_string();
    let reverted = reverted_pin_marker_key(&project_id, &pin.session.session_id);
    if let Err(err) = replay_notes(deps).delete(&reverted).await {
        tracing::warn!(
            project_id = %project_id,
            session = %pin.session.session_id,
            "Rum:MaterializePinnedSessions: could not remove the mark of an earlier revert: {err}"
        );
    }

    sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "materializedAt" = $2, "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(pin.id)
    .bind(Utc::now())
    .execute(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    Ok(MaterializePinOutcome::Materialized)
}

/// Makes the copies of the pins that have none yet, each with `materializedAt` once they are
/// there. A pin that ended before that is left to [`reconcile_pinned_copies`].
pub(super) async fn materialize_pinned_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch_base) = deps.clickhouse else {
        return Ok(0);
    };

    type PendingPinRow = (Uuid, Uuid, Uuid, String, Option<DateTime<Utc>>);
    let pins: Vec<PendingPinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId", "expiresAt"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL
             AND "materializedAt" IS NULL
             AND ("expiresAt" IS NULL OR "expiresAt" > $2)
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(MAX_PINS_PER_RUN)
    .bind(Utc::now())
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if pins.is_empty() {
        return Ok(0);
    }

    let ch_ctx = PinnedChContext::new(deps, ch_base).await?;
    let mut materialized = 0_u64;
    let mut deferred = 0_u64;
    let mut erased_removed = 0_u64;
    let mut empty_removed = 0_u64;
    let mut failed_count = 0_u64;
    let mut first_error: Option<String> = None;
    let mut worked = 0_u64;

    for (id, project_id, app_id, session_id, expires_at) in pins {
        if deadline.has_passed() {
            break;
        }
        worked = worked.saturating_add(1);
        let pending = PendingPin {
            id,
            session: PinnedSession {
                project_id,
                app_id,
                session_id,
            },
            expires_at,
        };
        match materialize_single_pin(deps, &ch_ctx, &pending).await {
            Ok(MaterializePinOutcome::Materialized) => {
                materialized = materialized.saturating_add(1);
            }
            Ok(MaterializePinOutcome::Deferred) => {
                deferred = deferred.saturating_add(1);
            }
            Ok(MaterializePinOutcome::ErasedRemoved) => {
                erased_removed = erased_removed.saturating_add(1);
            }
            Ok(MaterializePinOutcome::EmptyRemoved) => {
                empty_removed = empty_removed.saturating_add(1);
            }
            Err(err) => {
                failed_count = failed_count.saturating_add(1);
                tracing::error!(
                    pin_id = %id,
                    session = %pending.session.session_id,
                    "Rum:MaterializePinnedSessions: could not materialize pin: {err}"
                );
                first_error.get_or_insert(err);
            }
        }
    }

    if worked > 0 {
        tracing::info!(
            "Rum:MaterializePinnedSessions: processed {worked} pin(s); materialized {materialized}, \
             deferred {deferred}, removed {erased_removed} erased, {empty_removed} empty, \
             {failed_count} failed."
        );
    }

    let done = worked.saturating_sub(failed_count);
    report.partial("pins", failed_count, done, first_error);
    Ok(materialized)
}

#[derive(Debug, Deserialize)]
struct OrdinaryRetentionRow {
    #[serde(rename = "chunkCount")]
    chunk_count: u64,
    #[serde(rename = "keptUntil")]
    kept_until: i64,
}

/// Takes a recording that is no longer pinned back to its ordinary retention: its header gets the
/// date its other chunks carry, or one that is over when there are none, and its pinned copies
/// are deleted, with its files when nothing else keeps it. Whether that was done: an erased
/// recording gets no new header (#16363).
async fn take_back(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext,
    session: &PinnedSession,
) -> Result<bool, String> {
    let project_id = session.project_id.to_string();
    if is_session_erased(deps, &project_id, &session.session_id).await? {
        return Ok(false);
    }

    let mut ordinary = Statement::from_sql(
        "SELECT count() AS chunkCount, toInt64(toUnixTimestamp(max(retentionDate))) AS keptUntil",
    );
    ordinary.append(&ch_ctx.rows_of("RumSessionChunkV1", session));
    ordinary.push_sql(" AND retentionDate >= now() AND isPinnedCopy = false");
    let ordinary = ch_ctx.read::<OrdinaryRetentionRow>(&ordinary).await?;
    let ordinary = ordinary.first().filter(|row| row.chunk_count > 0);
    let kept_until = ordinary.map_or_else(
        || (Utc::now() - ChronoDuration::days(1)).timestamp(),
        |row| row.kept_until,
    );

    // The newest header, also one that is past its date.
    let mut header = Statement::from_sql("SELECT *");
    header.append(&ch_ctx.rows_of("RumSessionV1", session));
    header.push_sql(" ORDER BY version DESC LIMIT 1");
    ch_ctx
        .write_again("RumSessionV1", &header, false, kept_until)
        .await?;

    if is_session_erased(deps, &project_id, &session.session_id).await? {
        ch_ctx.delete_rows(session, false).await?;
        return Ok(false);
    }

    ch_ctx.delete_rows(session, true).await?;
    if ordinary.is_none() {
        delete_files(deps, session).await?;
    }
    mark_session_reverted(deps, &project_id, &session.session_id).await;
    Ok(true)
}

/// A session as ClickHouse names it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinnedSessionKey {
    project_id: String,
    rum_application_id: String,
    session_id: String,
}

/// Every session that ClickHouse has a pinned copy of, whatever its date, and every one whose pin
/// says that it was copied: one that has a pin and lost its copies is still kept.
async fn pinned_sessions(
    ch: &ClickHouseClient,
    pool: &sqlx::PgPool,
) -> Result<Vec<PinnedSession>, HandlerError> {
    let mut copied = Statement::new();
    for (table, _) in RECORDING_TABLES {
        if !copied.is_empty() {
            copied.push_sql(" UNION DISTINCT ");
        }
        copied.push_sql("SELECT projectId, rumApplicationId, sessionId FROM ");
        copied.push_identifier(ch.database());
        copied.push_sql(&format!(
            ".{table} WHERE isPinnedCopy = true GROUP BY projectId, rumApplicationId, sessionId"
        ));
    }
    let copied = ch
        .query_statement_rows::<PinnedSessionKey>(&copied, &pinned_query_settings(30))
        .await
        .map_err(failed)?;
    let mut sessions: Vec<PinnedSession> = copied
        .into_iter()
        .filter(|row| !row.session_id.is_empty())
        .filter_map(|row| {
            Some(PinnedSession {
                project_id: Uuid::parse_str(row.project_id.trim()).ok()?,
                app_id: Uuid::parse_str(row.rum_application_id.trim()).ok()?,
                session_id: row.session_id,
            })
        })
        .collect();

    let pinned: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT "projectId", "rumApplicationId", "sessionId"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL AND "materializedAt" IS NOT NULL"#,
    )
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    sessions.extend(
        pinned
            .into_iter()
            .map(|(project_id, app_id, session_id)| PinnedSession {
                project_id,
                app_id,
                session_id,
            }),
    );
    Ok(sessions)
}

/// What became of a session that is pinned, or was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reconciled {
    AsItWas,
    Copied,
    TakenBack,
    Erased,
}

/// Holds one session to the pin it has now: kept as long as that says, or taken back to its
/// ordinary retention when it has none.
async fn reconcile_pinned_session(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext,
    session: &PinnedSession,
) -> Result<Reconciled, String> {
    let Some(pin) = pin_of(&deps.pool, session).await? else {
        let project_id = session.project_id.to_string();
        if was_session_recently_reverted(deps, &project_id, &session.session_id).await {
            return Ok(Reconciled::AsItWas);
        }
        let is_taken_back = take_back(deps, ch_ctx, session).await?;
        return Ok(if is_taken_back {
            Reconciled::TakenBack
        } else {
            Reconciled::Erased
        });
    };
    if pin.materialized_at.is_none() {
        // `Rum:MaterializePinnedSessions` is about to copy it.
        return Ok(Reconciled::AsItWas);
    }
    Ok(
        match keep_for_pin(deps, ch_ctx, session, pin.id, pin.expires_at).await? {
            Kept::Copied => Reconciled::Copied,
            Kept::AsItWas => Reconciled::AsItWas,
            Kept::Erased => Reconciled::Erased,
        },
    )
}

/// Removes the pins that have ended, then holds every session that is pinned or has copies to
/// its pin ([`reconcile_pinned_session`]). A run whose time is up is carried on by the next.
pub(super) async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch_base) = deps.clickhouse else {
        return Ok(0);
    };
    let ch_ctx = PinnedChContext::new(deps, ch_base).await?;

    // In one statement: whoever moves the end of a pin on either does so before it is removed, or
    // hears that it is gone.
    let ended = sqlx::query(
        r#"DELETE FROM "RumSessionPin" WHERE "deletedAt" IS NULL AND "expiresAt" <= $1"#,
    )
    .bind(Utc::now())
    .execute(&deps.pool)
    .await
    .map_err(failed)?
    .rows_affected();

    let place = read_cursor(deps.cache.as_ref(), RECONCILE_PINNED_COPIES_JOB).await;
    let sessions = order_for_rotation(
        pinned_sessions(&ch_ctx.ch, &deps.pool).await?,
        |session| Some(session.key()),
        place.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), RECONCILE_PINNED_COPIES_JOB);
    let (mut copied, mut taken_back, mut erased) = (0_u64, 0_u64, 0_u64);
    let mut failed_count = 0_u64;
    let mut first_error: Option<String> = None;
    for (key, session) in &sessions {
        if !rotation.begin(key, deadline).await {
            break;
        }
        match reconcile_pinned_session(deps, &ch_ctx, session).await {
            Ok(Reconciled::AsItWas) => {}
            Ok(Reconciled::Copied) => copied = copied.saturating_add(1),
            Ok(Reconciled::TakenBack) => taken_back = taken_back.saturating_add(1),
            Ok(Reconciled::Erased) => erased = erased.saturating_add(1),
            Err(err) => {
                failed_count = failed_count.saturating_add(1);
                tracing::error!(
                    project_id = %session.project_id,
                    session = %session.session_id,
                    "Rum:ReconcilePinnedCopies: could not reconcile pinned session: {err}"
                );
                first_error.get_or_insert(err);
            }
        }
    }
    rotation.finish(sessions.len());

    let changed = copied.saturating_add(taken_back);
    if ended > 0 || changed > 0 || erased > 0 {
        tracing::info!(
            "Rum:ReconcilePinnedCopies: looked at {} session(s); {ended} pin(s) ended, copied \
             {copied} once more, took {taken_back} back to their ordinary retention, {erased} erased.",
            rotation.started
        );
    }
    let done = rotation.started.saturating_sub(failed_count);
    report.partial("pinned sessions", failed_count, done, first_error);
    Ok(changed)
}

#[derive(Debug, Deserialize)]
struct LiveSessionIdRow {
    #[serde(rename = "sessionId")]
    session_id: String,
}

/// Minimum age of an offloaded session-replay blob before retention cleanup may delete it
/// (`#21812`): a newly written blob whose ClickHouse row is still queued in telemetry ingest
/// or the WAL must never be deleted before ClickHouse indexes its session row.
const MIN_REPLAY_BLOB_CLEANUP_AGE_SECS: i64 = 15 * 60;

/// Returns `true` when `last_modified_unix_secs` is old enough (at least `min_age_secs` before
/// `now_unix_secs`) for orphan retention cleanup to delete it. Blobs with no timestamp or newer
/// than `min_age_secs` are left alone until a later run (`#21812`).
fn is_replay_blob_old_enough(
    last_modified_unix_secs: Option<i64>,
    now_unix_secs: i64,
    min_age_secs: i64,
) -> bool {
    last_modified_unix_secs
        .is_some_and(|modified| now_unix_secs.saturating_sub(modified) >= min_age_secs)
}

/// Deletes offloaded `session-replay/{projectId}/{sessionId}/...` blobs from
/// `ou-blob` whose ClickHouse session rows (`RumSessionV1` and
/// `RumSessionChunkV1`) have all expired past retention and which have no active
/// `RumSessionPin` in PostgreSQL (`#16364`).
///
/// Leaves blobs younger than [`MIN_REPLAY_BLOB_CLEANUP_AGE_SECS`] alone so a
/// newly offloaded chunk whose ClickHouse metadata row is still waiting in the
/// telemetry WAL or queue is never deleted prematurely (`#21812`).
///
/// Instant no-op when no `BlobStore` is configured via `deps.blob_store` or
/// `BLOB_STORE_BACKEND` / `BLOB_STORE_LOCAL_DIR`.
pub(super) async fn cleanup_expired_session_replay_blobs(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(blob_store) = deps.effective_blob_store().map_err(HandlerError::Failed)? else {
        return Ok(0);
    };

    let metas = match blob_store.list_prefix("session-replay").await {
        Ok(metas) => metas,
        Err(BlobError::NotFound(_)) => return Ok(0),
        Err(err) => {
            return Err(HandlerError::failed_because(
                format!("session replay blob list failed: {err}"),
                &err,
            ));
        }
    };
    if metas.is_empty() {
        return Ok(0);
    }

    let now = Utc::now();
    let now_unix_secs = now.timestamp();

    // Group eligible blob keys (at least MIN_REPLAY_BLOB_CLEANUP_AGE_SECS old) by decoded
    // (project_id, session_id).
    let mut by_project: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for meta in metas {
        if !is_replay_blob_old_enough(
            meta.last_modified_unix_secs,
            now_unix_secs,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS,
        ) {
            continue;
        }
        let mut parts = meta.key.split('/');
        let Some("session-replay") = parts.next() else {
            continue;
        };
        let Some(proj_seg) = parts.next() else {
            continue;
        };
        let Some(sess_seg) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        let project_id = decode_session_replay_blob_segment(proj_seg);
        let session_id = decode_session_replay_blob_segment(sess_seg);
        by_project
            .entry(project_id)
            .or_default()
            .entry(session_id)
            .or_default()
            .push(meta.key);
    }

    let db = ch.database();
    let mut deleted = 0_u64;

    for (project_id, sessions) in by_project {
        if deadline.has_passed() {
            break;
        }
        let session_ids: Vec<String> = sessions.keys().cloned().collect();

        for chunk in session_ids.chunks(BLOB_RETENTION_BATCH_SIZE) {
            if deadline.has_passed() {
                break;
            }

            let mut live_sessions: HashSet<String> = HashSet::new();
            let settings = pinned_query_settings(30);
            for table in ["RumSessionV1", "RumSessionChunkV1"] {
                let mut stmt = Statement::from_sql("SELECT DISTINCT sessionId FROM ");
                stmt.push_identifier(db);
                stmt.push_sql(&format!(".{table} WHERE projectId = "));
                stmt.push_param(ChParamType::String, &project_id);
                stmt.push_sql(" AND sessionId IN ");
                stmt.push_text_in_list(chunk, false);
                stmt.push_sql(" AND retentionDate >= now()");
                let rows = ch
                    .query_statement_rows::<LiveSessionIdRow>(&stmt, &settings)
                    .await
                    .map_err(failed)?;
                for row in rows {
                    live_sessions.insert(row.session_id);
                }
            }

            if let Ok(pid_uuid) = Uuid::parse_str(project_id.trim()) {
                let pinned: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "sessionId"
                       FROM "RumSessionPin"
                       WHERE "projectId" = $1
                         AND "sessionId" = ANY($2)
                         AND "deletedAt" IS NULL
                         AND ("expiresAt" IS NULL OR "expiresAt" > $3)"#,
                )
                .bind(pid_uuid)
                .bind(chunk)
                .bind(now)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;
                for sid in pinned {
                    live_sessions.insert(sid);
                }
            }

            for sid in chunk {
                if deadline.has_passed() {
                    break;
                }
                if live_sessions.contains(sid) {
                    continue;
                }
                if let Some(keys) = sessions.get(sid) {
                    for key in keys {
                        match blob_store.delete(key).await {
                            Ok(()) => deleted = deleted.saturating_add(1),
                            Err(BlobError::NotFound(_)) => {}
                            Err(err) => {
                                return Err(HandlerError::failed_because(
                                    format!(
                                        "session replay blob retention delete failed for '{key}': {err}"
                                    ),
                                    &err,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(deleted)
}

#[cfg(test)]
mod min_age_tests {
    use super::*;

    /// Regression for #21812: replay blob cleanup leaves newly written blobs (whose ClickHouse
    /// metadata may still be queued in telemetry ingest) alone until they reach minimum age.
    #[test]
    fn replay_blob_cleanup_enforces_minimum_age() {
        let now = 1_800_000_000_i64;
        assert!(!is_replay_blob_old_enough(
            None,
            now,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS
        ));
        assert!(!is_replay_blob_old_enough(
            Some(now),
            now,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS
        ));
        assert!(!is_replay_blob_old_enough(
            Some(now - MIN_REPLAY_BLOB_CLEANUP_AGE_SECS + 1),
            now,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS
        ));
        assert!(is_replay_blob_old_enough(
            Some(now - MIN_REPLAY_BLOB_CLEANUP_AGE_SECS),
            now,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS
        ));
        assert!(is_replay_blob_old_enough(
            Some(now - 3600),
            now,
            MIN_REPLAY_BLOB_CLEANUP_AGE_SECS
        ));
    }
}
