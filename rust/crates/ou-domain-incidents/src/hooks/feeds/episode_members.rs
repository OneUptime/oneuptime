//! Episode member feed hooks (`IncidentEpisodeMember`, `AlertEpisodeMember`) and episode sync.

use super::*;
use crate::grouping::{
    add_refusal, episode_in_the_way, mark_first_membership, membership_lock_key, rejoin_refusal,
};
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::MONOTONIC_UPDATED_AT_SQL;
use ou_model_hooks::record_entries::display_number;
use ou_model_hooks::service_references::find_as_caller;
use ou_schema_ir::PgTableDescriptor;
use sqlx::PgExecutor;

/// Monotonic millisecond `updatedAt` expression for aliased `UPDATE "{ep_table}" e` queries.
const MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL: &str = "GREATEST(date_trunc('milliseconds', clock_timestamp()), COALESCE(date_trunc('milliseconds', e.\"updatedAt\") + interval '1 millisecond', date_trunc('milliseconds', clock_timestamp())))";

// ============================================================================
// Episode Member Feed Hooks (`IncidentEpisodeMember`, `AlertEpisodeMember`)
// ============================================================================

pub(super) struct EpisodeMemberFeedHooks {
    pub(super) is_incident: bool,
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
}

impl EpisodeMemberFeedHooks {
    /// The columns a member names its episode and its record by.
    const fn columns(&self) -> (&'static str, &'static str) {
        if self.is_incident {
            ("incidentEpisodeId", "incidentId")
        } else {
            ("alertEpisodeId", "alertId")
        }
    }

    /// The record and the episode that a create names. None for a create that does not name both,
    /// and for a server without a pool.
    fn joining(&self, create_by: &CreateBy) -> Option<(&PgPool, Joining)> {
        let (ep_col, rec_col) = self.columns();
        let named = |column: &str| Uuid::parse_str(&id_of(&create_by.data, column)).ok();
        let project = project_of(&create_by.data, create_by.props.tenant_id.as_deref())?;
        let kind = if self.is_incident {
            EpisodeKind::Incident
        } else {
            EpisodeKind::Alert
        };
        let record_id = named(rec_col)?;
        let joining = Joining {
            kind,
            project_id: Uuid::parse_str(&project).ok()?,
            episode_id: named(ep_col)?,
            record_id,
            lock_key: membership_lock_key(kind, record_id),
        };
        Some((self.postgres.as_ref()?, joining))
    }

    /// Why a create is refused, if it is: its record is in the episode already, or in another one
    /// while the project allows one for each. That one is named where the caller may read it.
    async fn refusal(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<Option<String>, DbError> {
        let Some((pool, joining)) = self.joining(create_by) else {
            return Ok(None);
        };
        let Some(holder) = joining.episode_in_the_way(pool).await? else {
            return Ok(None);
        };
        let (episodes, records, number) = if self.is_incident {
            ("IncidentEpisode", "Incident", "incidentNumber")
        } else {
            ("AlertEpisode", "Alert", "alertNumber")
        };
        let root = InteractionProps::root();
        let record = number_of(ctx, (records, number), joining.record_id, &root).await?;
        let episode = (episodes, "episodeNumber");
        let episode = number_of(ctx, episode, holder, &create_by.props).await?;
        Ok(Some(joining.refusal(holder, &record, &episode)))
    }

    /// The episode as its channels know it.
    fn episode(&self, project_id: &str, episode_id: &str) -> WorkspaceRecord {
        let kind = if self.is_incident {
            WorkspaceEventType::IncidentEpisode
        } else {
            WorkspaceEventType::AlertEpisode
        };
        WorkspaceRecord::new(project_id, kind, episode_id)
    }

    /// Writes the episode of `records` that name one they are not in any more: of two deletes that
    /// take a record off two episodes at the same moment, neither knows of the other before.
    async fn name_latest_episodes(
        &self,
        service: &PgService,
        records: &[Uuid],
        caller: &InteractionProps,
    ) -> Result<(), DbError> {
        let Some(pool) = &self.postgres else {
            return Ok(());
        };
        let updates = updates_to_latest_episode(pool, self.is_incident, records, &[], caller);
        for (table, update) in updates.await? {
            service.update_by(table, update).await?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct DeletedEpisodeMembers {
    rows: Vec<PgRow>,
    /// Counts their episodes again without them. `None` for a server without a pool.
    counted: Option<Arc<CountedWithout>>,
}

/// Builds an internal root `InteractionProps` that preserves caller actor attribution (`user_id`,
/// `api_key_id`, `api_key_name`, `user_type`, `request_id`) and tenant scope so `PgService`
/// audit logs, user attribution columns, and feed author rendering reflect who asked for the
/// write while skipping redundant caller RBAC checks that were already enforced up front.
pub(crate) fn actor_root_props(project_id: &str, caller: &InteractionProps) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = caller.user_id.clone();
    props.user_type = caller.user_type;
    props.is_master_admin = caller.is_master_admin;
    props.api_key_id = caller.api_key_id.clone();
    props.api_key_name = caller.api_key_name.clone();
    props.mcp_oauth_grant_id = caller.mcp_oauth_grant_id.clone();
    props.mcp_client_name = caller.mcp_client_name.clone();
    props.workflow_id = caller.workflow_id.clone();
    props.workflow_name = caller.workflow_name.clone();
    props.request_id = caller.request_id.clone();
    props
}

/// Returns `true` when either the episode or the member incident/alert is private (fail-closed
/// on missing/unknown rows) so workflow triggers are never emitted for private records.
async fn is_episode_member_private(
    pool: &PgPool,
    is_incident: bool,
    episode_id: Uuid,
    record_id: Uuid,
) -> Result<bool, DbError> {
    let (ep_table, rec_table) = if is_incident {
        ("IncidentEpisode", "Incident")
    } else {
        ("AlertEpisode", "Alert")
    };
    let ep_private: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("isPrivate", FALSE) FROM "{ep_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if ep_private != Some(false) {
        return Ok(true);
    }
    let rec_private: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("isPrivate", FALSE) FROM "{rec_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(rec_private != Some(false))
}

/// Returns the most severe severity ID (lowest `order`) among `record_ids`, matching Node's
/// `IncidentEpisodeMemberService.getMostSevereSeverityId` / `AlertEpisodeMemberService`.
pub(crate) async fn most_severe_severity_of_records(
    pool: &PgPool,
    is_incident: bool,
    record_ids: &[Uuid],
) -> Result<Option<Uuid>, DbError> {
    if record_ids.is_empty() {
        return Ok(None);
    }
    let (rec_table, sev_col, sev_table) = if is_incident {
        ("Incident", "incidentSeverityId", "IncidentSeverity")
    } else {
        ("Alert", "alertSeverityId", "AlertSeverity")
    };
    let sev_id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"
           FROM "{sev_table}"
           WHERE "deletedAt" IS NULL
             AND "_id" IN (SELECT "{sev_col}" FROM "{rec_table}"
                           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL)
           ORDER BY {}
           LIMIT 1"#,
        in_list_order(sev_table)
    )))
    .bind(record_ids)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(sev_id)
}

/// Recounts live episode members, updates `incidentCount`/`alertCount` and `last*AddedAt`, and
/// re-renders count-based title/description templates without triggering episode update hooks
/// (matching Node's `countIncidentsAdded` / `countAlertsAdded`). A new title or description may let
/// a policy of the episode page that waits. Returns the updated member count.
pub(crate) async fn sync_episode_count_and_templates(
    pool: &PgPool,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
) -> Result<i32, DbError> {
    let failed = |error: sqlx::Error| DbError::Database(error.to_string());
    let mut tx = pool.begin().await.map_err(failed)?;
    let counted = count_episode_records(&mut tx, is_incident, (project_id, episode_id), true);
    let (count, _) = counted.await.map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(count)
}

/// Does what [`sync_episode_count_and_templates`] does on `conn`, whose transaction has just added
/// records to the episode, or (`added` is `false`) taken some off it. Of transactions that do so at
/// the same moment, one counts after the other. Returns the count, and which of its columns the
/// episode's workflows are told of: records that go from it start them, as they do in Node
/// (`updateIncidentCount` / `updateAlertCount`), and records added do not.
pub(super) async fn count_episode_records(
    conn: &mut PgConnection,
    is_incident: bool,
    (project_id, episode_id): (Uuid, Uuid),
    added: bool,
) -> Result<(i32, Vec<&'static str>), sqlx::Error> {
    let (ep_table, member_table, ep_col, rec_col, rec_table, count_col, last_col, kind) =
        if is_incident {
            (
                "IncidentEpisode",
                "IncidentEpisodeMember",
                "incidentEpisodeId",
                "incidentId",
                "Incident",
                "incidentCount",
                "lastIncidentAddedAt",
                EpisodeKind::Incident,
            )
        } else {
            (
                "AlertEpisode",
                "AlertEpisodeMember",
                "alertEpisodeId",
                "alertId",
                "Alert",
                "alertCount",
                "lastAlertAddedAt",
                EpisodeKind::Alert,
            )
        };

    // The lock that an update of the episode takes. A stronger one would wait for whoever adds a
    // record to it, who would wait for this one.
    let ep_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "titleTemplate", "descriptionTemplate"
           FROM "{ep_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           FOR NO KEY UPDATE"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_optional(&mut *conn)
    .await?;

    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_one(&mut *conn)
    .await?;

    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(0)).unwrap_or(0);

    let Some(ep_row) = ep_row else {
        return Ok((count_i32, Vec::new()));
    };
    let title_template: Option<String> = ep_row.try_get("titleTemplate").ok().flatten();
    let desc_template: Option<String> = ep_row.try_get("descriptionTemplate").ok().flatten();

    let rendered_title = title_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize);
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize));

    let now = Utc::now();
    let mut changed: Vec<&'static str> = Vec::new();
    let are_texts_new = if added {
        let is_new: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}" e
               SET "{count_col}" = $2,
                   "{last_col}" = GREATEST(COALESCE(e."{last_col}", $3), $3),
                   "title" = COALESCE($4, e."title"),
                   "description" = COALESCE($5, e."description"),
                   "updatedAt" = {MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL},
                   "version" = e."version" + 1
               FROM (SELECT "title", "description" FROM "{ep_table}" WHERE "_id" = $1) old
               WHERE e."_id" = $1 AND e."deletedAt" IS NULL
               RETURNING e."title" IS DISTINCT FROM old."title"
                           OR e."description" IS DISTINCT FROM old."description""#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(now)
        .bind(rendered_title)
        .bind(rendered_desc)
        .fetch_optional(&mut *conn)
        .await?;
        is_new.unwrap_or_default()
    } else {
        let is_new: Option<(bool, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}" e
               SET "{count_col}" = $2,
                   "title" = COALESCE($3, e."title"),
                   "description" = COALESCE($4, e."description"),
                   "updatedAt" = {MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL},
                   "version" = e."version" + 1
               FROM (SELECT "{count_col}" AS "count", "title", "description"
                     FROM "{ep_table}" WHERE "_id" = $1) old
               WHERE e."_id" = $1 AND e."deletedAt" IS NULL
               RETURNING e."{count_col}" IS DISTINCT FROM old."count",
                         e."title" IS DISTINCT FROM old."title",
                         e."description" IS DISTINCT FROM old."description""#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(rendered_title)
        .bind(rendered_desc)
        .fetch_optional(&mut *conn)
        .await?;
        let (count, title, description) = is_new.unwrap_or_default();
        let columns = [
            (count_col, count),
            ("title", title),
            ("description", description),
        ];
        changed.extend(
            columns
                .into_iter()
                .filter_map(|(column, is_new)| is_new.then_some(column)),
        );
        title || description
    };
    if are_texts_new {
        queue_pages_of_new_texts(conn, kind, (project_id, episode_id)).await?;
    }
    Ok((count_i32, changed))
}

/// The number that the row `id` of a table is called by, empty where `props` may not read it.
async fn number_of(
    ctx: HookContext<'_>,
    (table, column): (&str, &str),
    id: Uuid,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let prefixed = format!("{column}WithPrefix");
    let columns = [column, prefixed.as_str()];
    let row = find_as_caller(ctx.service, table, &id.to_string(), &columns, props).await?;
    Ok(row
        .map(|row| display_number(&row, column))
        .unwrap_or_default())
}

/// A record on its way into an episode, decided and written under the lock of its memberships
/// ([`membership_lock_key`]): of two adds of one record made at the same moment, the second waits
/// for the first and is then decided as any later one.
#[derive(Debug)]
struct Joining {
    kind: EpisodeKind,
    project_id: Uuid,
    episode_id: Uuid,
    record_id: Uuid,
    lock_key: String,
}

impl Joining {
    /// The episode that keeps the record out of this one, read through `executor`.
    async fn episode_in_the_way(
        &self,
        executor: impl PgExecutor<'_>,
    ) -> Result<Option<Uuid>, DbError> {
        let record = (self.project_id, self.record_id);
        episode_in_the_way(executor, self.kind, record, Some(self.episode_id))
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }

    /// Why the record does not join while it is in the episode `holder`. Both are named by their
    /// numbers, which are empty for one that is not named.
    fn refusal(&self, holder: Uuid, record: &str, episode: &str) -> String {
        if holder == self.episode_id {
            rejoin_refusal(self.kind)
        } else {
            add_refusal(self.kind, record, episode)
        }
    }
}

#[async_trait]
impl CreateLimit for Joining {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    /// Refuses as a taken value, which [`EpisodeMemberFeedHooks::word_lost_create`] words again
    /// with the names the caller may read.
    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let Some(holder) = self.episode_in_the_way(connection).await? else {
            return Ok(());
        };
        Err(DbError::ValueTaken {
            message: self.refusal(holder, "", ""),
            key_columns: Vec::new(),
            constraint: None,
            field: None,
            taken_by: None,
        })
    }
}

#[async_trait]
impl WritesWithRecord for Joining {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    /// Says whether the membership is the record's first, and counts the episode's records.
    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        let failed = |error: sqlx::Error| DbError::Database(error.to_string());
        mark_first_membership(connection, self.kind, self.record_id, self.episode_id)
            .await
            .map_err(failed)?;
        let is_incident = self.kind == EpisodeKind::Incident;
        let episode = (self.project_id, self.episode_id);
        count_episode_records(connection, is_incident, episode, true)
            .await
            .map_err(failed)?;
        Ok(())
    }
}

/// How often a raise compares an episode's severity and writes a more severe one over it, before it
/// gives up (`MAX_SEVERITY_RAISE_ATTEMPTS`).
const MAX_SEVERITY_RAISES: usize = 10;

/// Raises an episode to the most severe of the severities of `record_ids`, when that is more severe
/// than its own or it has none, as an update of it (`updateEpisodeSeverity` with `onlyIfHigher` in
/// Node's episode services): its feed says so, its policies that wait page where a rule lets them
/// now, and its workflows run. Written only over the severity it was compared with: of two records
/// that join at the same moment, the episode takes the more severe one's.
pub(crate) async fn raise_episode_severity_via_service(
    pool: &PgPool,
    service: &PgService,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    record_ids: &[Uuid],
    caller: &InteractionProps,
) -> Result<bool, DbError> {
    let (ep_table, sev_col, sev_table) = if is_incident {
        ("IncidentEpisode", "incidentSeverityId", "IncidentSeverity")
    } else {
        ("AlertEpisode", "alertSeverityId", "AlertSeverity")
    };
    let (Some(severity), Some(episodes)) = (
        most_severe_severity_of_records(pool, is_incident, record_ids).await?,
        find_table(ep_table),
    ) else {
        return Ok(false);
    };
    let props = actor_root_props(&project_id.to_string(), caller);
    for _ in 0..MAX_SEVERITY_RAISES {
        let less_severe: Option<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT episode."{sev_col}"
               FROM "{ep_table}" episode
               JOIN "{sev_table}" raised ON raised."_id" = $3
               LEFT JOIN "{sev_table}" held
                 ON held."_id" = episode."{sev_col}" AND held."deletedAt" IS NULL
               WHERE episode."_id" = $1 AND episode."projectId" = $2
                 AND episode."deletedAt" IS NULL
                 AND (held."_id" IS NULL
                      OR COALESCE(raised."order", 1000) < COALESCE(held."order", 1000))"#
        )))
        .bind(episode_id)
        .bind(project_id)
        .bind(severity)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some(less_severe) = less_severe else {
            return Ok(false);
        };
        let as_compared = Map::from_iter([
            ("_id".to_string(), json!(episode_id)),
            (
                sev_col.to_string(),
                less_severe.map_or_else(|| json!({ "_type": "IsNull" }), |id| json!(id)),
            ),
        ]);
        let raised = PgRow::from_iter([(sev_col.to_string(), json!(severity))]);
        let written = service
            .update_by(episodes, UpdateBy::new(as_compared, raised, props.clone()))
            .await?;
        if written > 0 {
            return Ok(true);
        }
    }
    warn!(
        episode_id = %episode_id,
        "the severity of an episode is changed all the time, so it could not be raised"
    );
    Ok(false)
}

/// The update of an incident's `incidentEpisodeId` or an alert's `alertEpisodeId`, made as an
/// update of the record so `On Update Incident` / `On Update Alert` workflows watching that column
/// fire (matching Node's `IncidentService.updateOneById` / `AlertService.updateOneById`).
pub(super) fn record_episode_pointer(
    is_incident: bool,
    project_id: &str,
    record_id: Uuid,
    episode_id: Option<Uuid>,
    caller: &InteractionProps,
) -> Option<(&'static PgTableDescriptor, UpdateBy)> {
    let (rec_table, ep_col) = if is_incident {
        ("Incident", "incidentEpisodeId")
    } else {
        ("Alert", "alertEpisodeId")
    };
    let table = find_table(rec_table)?;
    let mut data = PgRow::new();
    data.insert(
        ep_col.to_string(),
        match episode_id {
            Some(ep) => Value::String(ep.to_string()),
            None => Value::Null,
        },
    );
    // Server-owned mirror write (`isRoot: true, tenantId: None`) so `refuse_episode_written`
    // (`A4-T2-18`) accepts it while still attributing the caller and firing `On Update` workflows.
    let mut props = actor_root_props(project_id, caller);
    props.tenant_id = None;
    Some((table, UpdateBy::by_id(record_id, data, props)))
}

/// Writes on an incident or an alert which episode it is in ([`record_episode_pointer`]).
pub(crate) async fn update_record_episode_pointer_via_service(
    service: &PgService,
    is_incident: bool,
    project_id: &str,
    record_id: Uuid,
    episode_id: Option<Uuid>,
    caller: &InteractionProps,
) -> Result<(), DbError> {
    let pointer = record_episode_pointer(is_incident, project_id, record_id, episode_id, caller);
    if let Some((table, update)) = pointer {
        service.update_by(table, update).await?;
    }
    Ok(())
}

/// Synchronizes episode member pointer (`incidentEpisodeId`/`alertEpisodeId`), member count,
/// `last*AddedAt`, episode severity elevation, and count-based title/description templates after
/// adding a member (`#14419` Finding 8), for a server without a record service.
pub(crate) async fn sync_episode_after_member_change(
    pool: &PgPool,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    record_id: Uuid,
) -> Result<(), DbError> {
    let (
        ep_table,
        member_table,
        ep_col,
        rec_col,
        rec_table,
        count_col,
        last_col,
        sev_col,
        sev_table,
        kind,
    ) = if is_incident {
        (
            "IncidentEpisode",
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            "Incident",
            "incidentCount",
            "lastIncidentAddedAt",
            "incidentSeverityId",
            "IncidentSeverity",
            EpisodeKind::Incident,
        )
    } else {
        (
            "AlertEpisode",
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            "Alert",
            "alertCount",
            "lastAlertAddedAt",
            "alertSeverityId",
            "AlertSeverity",
            EpisodeKind::Alert,
        )
    };

    // 1. Update record's direct episode pointer (`incidentEpisodeId` / `alertEpisodeId`).
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{rec_table}"
           SET "{ep_col}" = $1, "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(record_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    // 2. Recount live members.
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(0)).unwrap_or(0);

    // 3. Load current episode templates & severity.
    let ep_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{sev_col}", "titleTemplate", "descriptionTemplate"
           FROM "{ep_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(ep_row) = ep_row else {
        return Ok(());
    };
    let current_sev: Option<Uuid> = ep_row.try_get(sev_col).ok().flatten();
    let title_template: Option<String> = ep_row.try_get("titleTemplate").ok().flatten();
    let desc_template: Option<String> = ep_row.try_get("descriptionTemplate").ok().flatten();

    // 4. Raise episode severity if the newly added member has a higher severity (lower `order`).
    let mut new_sev = current_sev;
    let rec_sev: Option<(Uuid, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT s."_id", COALESCE(s."order", 1000)::int
           FROM "{rec_table}" r
           JOIN "{sev_table}" s ON s."_id" = r."{sev_col}" AND s."deletedAt" IS NULL
           WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if let Some((rec_sev_id, rec_order)) = rec_sev {
        let should_raise = match current_sev {
            None => true,
            Some(cur_id) if cur_id == rec_sev_id => false,
            Some(cur_id) => {
                let cur_order: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT COALESCE("order", 1000)::int FROM "{sev_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                )))
                .bind(cur_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                cur_order.is_none_or(|co| rec_order < co)
            }
        };
        if should_raise {
            new_sev = Some(rec_sev_id);
        }
    }

    // 5. Re-render title / description templates if present.
    let rendered_title = title_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1));
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1)));

    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{ep_table}"
           SET "{count_col}" = $2,
               "{last_col}" = GREATEST(COALESCE("{last_col}", $3), $3),
               "{sev_col}" = COALESCE($4, "{sev_col}"),
               "title" = COALESCE($5, "title"),
               "description" = COALESCE($6, "description"),
               "updatedAt" = {MONOTONIC_UPDATED_AT_SQL},
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(count_i32)
    .bind(Utc::now())
    .bind(new_sev)
    .bind(rendered_title)
    .bind(rendered_desc)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(())
}

#[async_trait]
impl ModelHooks for EpisodeMemberFeedHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !is_set(&create_by.data, "addedAt") {
            create_by
                .data
                .insert("addedAt".to_string(), json!(Utc::now().to_rfc3339()));
        }
        if !create_by.props.is_root {
            if let Some(uid) = &create_by.props.user_id {
                create_by
                    .data
                    .insert("addedByUserId".to_string(), Value::String(uid.clone()));
            }
        }
        match self.refusal(ctx, &create_by).await? {
            Some(refusal) => refuse(refusal),
            None => Ok(OnCreate::new(create_by)),
        }
    }

    /// An add that came second is refused as any later one.
    async fn word_lost_create(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
        refusal: DbError,
    ) -> DbError {
        match self.refusal(ctx, create_by).await {
            Ok(Some(words)) => DbError::BadData(words),
            _ => refusal,
        }
    }

    /// The record names the episode, and the episode counts the record, in the transaction that
    /// adds it (Node does both once it is added): a server that stops in between leaves no record
    /// that is in an episode and not counted.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let create_by = &mut on_create.create_by;
        let Some((_, joining)) = self.joining(create_by) else {
            return Ok(());
        };
        on_create.updates.extend(record_episode_pointer(
            self.is_incident,
            &joining.project_id.to_string(),
            joining.record_id,
            Some(joining.episode_id),
            &create_by.props,
        ));
        let joining = Arc::new(joining);
        create_by.limits.push(joining.clone());
        create_by.writes.push(joining);
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let (ep_col, rec_col) = self.columns();
        let ep_id = id_of(&created, ep_col);
        let rec_id = id_of(&created, rec_col);
        if project_id.is_empty() || ep_id.is_empty() || rec_id.is_empty() {
            return Ok(created);
        }

        // One of several records added at once (`EpisodeMembersBatch`): the caller writes the
        // consolidated feed entry and raises the severity once.
        let misc = &on_create.create_by.misc_data_props;
        let is_added_together = on_create.create_by.props.is_root
            && misc.get(EPISODE_MEMBERS_ADDED_TOGETHER) == Some(&Value::Bool(true));

        if let (Some(pool), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            // Private incidents, alerts, or episodes must never fire member workflows (fail-closed).
            match is_episode_member_private(pool, self.is_incident, ep_uuid, rec_uuid).await {
                Ok(true) | Err(_) => {
                    on_create.starts_workflows = false;
                }
                Ok(false) => {}
            }
        }

        if is_added_together {
            return Ok(created);
        }

        self.feeds
            .tell_members_added(
                ctx.service,
                &self.episode(&project_id, &ep_id),
                std::slice::from_ref(&rec_id),
                created.get("addedByUserId").and_then(Value::as_str),
                &on_create.create_by.props,
            )
            .await;

        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            if let Err(err) = raise_episode_severity_via_service(
                pool,
                ctx.service,
                self.is_incident,
                proj_uuid,
                ep_uuid,
                &[rec_uuid],
                &on_create.create_by.props,
            )
            .await
            {
                error!(
                    episode_id = %ep_uuid,
                    record_id = %rec_uuid,
                    error = %err,
                    "Failed raising episode severity after member create"
                );
            }
        }

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let (ep_col, rec_col) = self.columns();
        let select = columns(&["_id", "projectId", ep_col, rec_col]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let id = |row: &PgRow, column: &str| Uuid::parse_str(&id_of(row, column)).ok();
        let mut counted = None;
        let mut updates = Vec::new();
        if let Some(pool) = &self.postgres {
            let gone: Vec<Uuid> = rows.iter().filter_map(|row| id(row, "_id")).collect();
            let records: Vec<Uuid> = rows.iter().filter_map(|row| id(row, rec_col)).collect();
            let episodes: BTreeSet<(Uuid, Uuid)> = rows
                .iter()
                .filter_map(|row| Some((id(row, "projectId")?, id(row, ep_col)?)))
                .collect();
            updates = updates_to_latest_episode(
                pool,
                self.is_incident,
                &records,
                &gone,
                &delete_by.props,
            )
            .await?;
            let without = Arc::new(CountedWithout::members(self.is_incident, records, episodes));
            delete_by.reads.push(without.clone());
            counted = Some(without);
        }
        let deleted = DeletedEpisodeMembers { rows, counted };
        let mut on_delete = OnDelete::with_carry_forward(delete_by, CarryForward::new(deleted));
        on_delete.updates = updates;
        Ok(on_delete)
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_delete.carry_forward.take::<DeletedEpisodeMembers>() else {
            return Ok(());
        };
        if let Some(counted) = &carried.counted {
            counted.tell().await;
            let named = self.name_latest_episodes(
                ctx.service,
                counted.records(),
                &on_delete.delete_by.props,
            );
            if let Err(error) = named.await {
                error!(%error, "Failed updating record episode pointers after member delete");
            }
        }
        let (ep_col, rec_col) = self.columns();
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for row in carried.rows {
            if !deleted_set.contains(&id_of(&row, "_id").to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            let ep_id = id_of(&row, ep_col);
            let rec_id = id_of(&row, rec_col);
            if project_id.is_empty() || ep_id.is_empty() {
                continue;
            }
            self.feeds
                .tell_member_removed(
                    ctx.service,
                    &self.episode(&project_id, &ep_id),
                    &rec_id,
                    &on_delete.delete_by.props,
                )
                .await;
        }
        Ok(())
    }
}
