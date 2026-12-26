//! Episodes that move by themselves: acknowledged and resolved with the records in them, and
//! resolved when none joined them for long enough.

use super::*;
use crate::episode_causes::{
    EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED, EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
    EPISODE_RESOLVED_ALL_ALERTS_RESOLVED, EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
    EPISODE_RESOLVED_NO_NEW_ALERT, EPISODE_RESOLVED_NO_NEW_INCIDENT,
};
use crate::escalation::TriggeredRecordKind;
use crate::record_on_call::RecordStateChange;
use ou_db_pg::PgService;
use sqlx::postgres::PgRow;
use sqlx::PgPool;

// ============================================================================
// 1. Episode Auto-Resolve & Auto-Acknowledge (`#14418` Finding 5)
// ============================================================================

/// Evaluates open alert or incident episodes using order-based state semantics:
/// - custom states placed after Resolved (e.g., "Closed") are treated as resolved;
/// - custom states placed after Acknowledged (e.g., "Investigating") are never moved back;
/// - transitions go through `deps.service.create` on `*EpisodeStateTimeline` so neighbor
///   `endsAt`, `resolvedAt`, feeds, on-call stop, and status page subscriber notifications run;
/// - per-episode failures are logged and isolated so remaining episodes still progress.
struct EpisodeTables {
    is_incident: bool,
    ep_table: &'static str,
    member_table: &'static str,
    rec_table: &'static str,
    state_table: &'static str,
    rule_table: &'static str,
    ep_col: &'static str,
    rec_col: &'static str,
    ep_state_col: &'static str,
    rec_state_col: &'static str,
    ep_rule_col: &'static str,
    all_resolved_col: &'static str,
    tl_table: &'static str,
    tl_state_col: &'static str,
    /// Why OneUptime acknowledged or resolved it, as its State Timeline says in the reader's
    /// language (`StatusChangeNotes`).
    all_acknowledged: &'static str,
    all_resolved: &'static str,
}

impl EpisodeTables {
    fn for_kind(is_incident: bool) -> Self {
        if is_incident {
            Self {
                is_incident: true,
                ep_table: "IncidentEpisode",
                member_table: "IncidentEpisodeMember",
                rec_table: "Incident",
                state_table: "IncidentState",
                rule_table: "IncidentGroupingRule",
                ep_col: "incidentEpisodeId",
                rec_col: "incidentId",
                ep_state_col: "currentIncidentStateId",
                rec_state_col: "currentIncidentStateId",
                ep_rule_col: "incidentGroupingRuleId",
                all_resolved_col: "allIncidentsResolvedAt",
                tl_table: "IncidentEpisodeStateTimeline",
                tl_state_col: "incidentStateId",
                all_acknowledged: EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
                all_resolved: EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
            }
        } else {
            Self {
                is_incident: false,
                ep_table: "AlertEpisode",
                member_table: "AlertEpisodeMember",
                rec_table: "Alert",
                state_table: "AlertState",
                rule_table: "AlertGroupingRule",
                ep_col: "alertEpisodeId",
                rec_col: "alertId",
                ep_state_col: "currentAlertStateId",
                rec_state_col: "currentAlertStateId",
                ep_rule_col: "alertGroupingRuleId",
                all_resolved_col: "allAlertsResolvedAt",
                tl_table: "AlertEpisodeStateTimeline",
                tl_state_col: "alertStateId",
                all_acknowledged: EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
                all_resolved: EPISODE_RESOLVED_ALL_ALERTS_RESOLVED,
            }
        }
    }

    /// Writes since when every record of the episode has been resolved, or that not all are.
    async fn write_all_resolved_at(
        &self,
        deps: &ExecutorDeps,
        ep_id: Uuid,
        since: Option<DateTime<Utc>>,
    ) -> Result<(), String> {
        (deps.service)
            .write_columns(
                self.ep_table,
                ep_id,
                [(self.all_resolved_col, json!(since))],
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

struct AutoResolveEpisodeRow {
    ep_id: Uuid,
    project_id: Uuid,
    current_state_id: Option<Uuid>,
    all_resolved_at: Option<DateTime<Utc>>,
    grouping_rule_id: Option<Uuid>,
    grouping_key: Option<String>,
    enable_resolve_delay: bool,
    resolve_delay_mins: i32,
    is_flapping: bool,
    enable_flapping: bool,
    flapping_cooldown_mins: i32,
    is_visible_sp: bool,
    is_private: bool,
}

impl AutoResolveEpisodeRow {
    /// The open episodes of a kind that are `which` (of `ep`), as [`Self::read`] reads them.
    fn select(tables: &EpisodeTables, which: &str) -> String {
        let extra_select = if tables.is_incident {
            r#"FALSE AS "isFlapping",
               FALSE AS "enableFlappingDetection",
               0::int AS "flappingCooldownMinutes",
               COALESCE(ep."isVisibleOnStatusPage", FALSE) AS "isVisibleOnStatusPage",
               COALESCE(ep."isPrivate", FALSE) AS "isPrivate""#
        } else {
            r#"COALESCE(ep."isFlapping", FALSE) AS "isFlapping",
               COALESCE(rule."enableFlappingDetection", FALSE) AS "enableFlappingDetection",
               COALESCE(rule."flappingCooldownMinutes", 0)::int AS "flappingCooldownMinutes",
               FALSE AS "isVisibleOnStatusPage",
               COALESCE(ep."isPrivate", FALSE) AS "isPrivate""#
        };
        format!(
            r#"SELECT ep."_id", ep."projectId", ep."{ep_state_col}" AS "currentStateId",
                      ep."{all_resolved_col}" AS "allResolvedAt",
                      ep."{ep_rule_col}" AS "groupingRuleId",
                      ep."groupingKey" AS "groupingKey",
                      COALESCE(rule."enableResolveDelay", FALSE) AS "enableResolveDelay",
                      COALESCE(rule."resolveDelayMinutes", 0)::int AS "resolveDelayMinutes",
                      {extra_select}
               FROM "{ep_table}" AS ep
               LEFT JOIN "{rule_table}" AS rule
                 ON rule."_id" = ep."{ep_rule_col}" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND ep."resolvedAt" IS NULL
                 AND {which}"#,
            ep_state_col = tables.ep_state_col,
            all_resolved_col = tables.all_resolved_col,
            ep_table = tables.ep_table,
            rule_table = tables.rule_table,
            ep_rule_col = tables.ep_rule_col,
        )
    }

    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            ep_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            current_state_id: row.try_get("currentStateId").ok().flatten(),
            all_resolved_at: row.try_get("allResolvedAt").ok().flatten(),
            grouping_rule_id: row.try_get("groupingRuleId").ok().flatten(),
            grouping_key: row.try_get("groupingKey").ok().flatten(),
            enable_resolve_delay: row.try_get("enableResolveDelay").unwrap_or(false),
            resolve_delay_mins: row.try_get("resolveDelayMinutes").unwrap_or(0),
            is_flapping: row.try_get("isFlapping").unwrap_or(false),
            enable_flapping: row.try_get("enableFlappingDetection").unwrap_or(false),
            flapping_cooldown_mins: row.try_get("flappingCooldownMinutes").unwrap_or(0),
            is_visible_sp: row.try_get("isVisibleOnStatusPage").unwrap_or(false),
            is_private: row.try_get("isPrivate").unwrap_or(false),
        })
    }

    /// How many minutes it stays open once every record in it is resolved.
    fn resolve_delay_minutes(&self) -> i64 {
        let delay = if self.enable_resolve_delay {
            self.resolve_delay_mins.max(0)
        } else {
            0
        };
        let cooldown = if self.is_flapping && self.enable_flapping {
            self.flapping_cooldown_mins.max(0)
        } else {
            0
        };
        i64::from(delay.max(cooldown))
    }

    /// Whether nobody has to look at it any more, with its records in the states `members`:
    /// every one is acknowledged, or further along. With all of them resolved only while
    /// something keeps it open: otherwise it is about to be resolved, and never was
    /// acknowledged.
    fn is_answered(&self, states: &[StateDefinition], members: &[Uuid]) -> bool {
        let all_are = |is_so: fn(&[StateDefinition], &str) -> bool| {
            members
                .iter()
                .all(|state| is_so(states, &state.to_string()))
        };
        !members.is_empty()
            && all_are(is_acknowledged_among)
            && (self.resolve_delay_minutes() > 0 || !all_are(is_resolved_among))
    }
}

/// The states of the records in the episode.
async fn member_states(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_id: Uuid,
) -> Result<Vec<Uuid>, String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."{rec_state_col}"
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#,
        rec_state_col = tables.rec_state_col,
        member_table = tables.member_table,
        rec_table = tables.rec_table,
        rec_col = tables.rec_col,
        ep_col = tables.ep_col,
    )))
    .bind(ep_id)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())
}

/// The state of an open episode as it is now; `None` once it is resolved or gone.
async fn open_episode_state(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_id: Uuid,
    states: &[StateDefinition],
) -> Result<Option<Option<Uuid>>, String> {
    let now: Option<(Option<Uuid>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{ep_state_col}", "resolvedAt"
               FROM "{ep_table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            ep_state_col = tables.ep_state_col,
            ep_table = tables.ep_table,
        )))
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(now
        .filter(|(state, resolved_at)| {
            resolved_at.is_none()
                && state.is_none_or(|state| !is_resolved_among(states, &state.to_string()))
        })
        .map(|(state, _)| state))
}

/// Acknowledges an open episode once every record in it is acknowledged, or further along, so
/// that its own on-call policy pages nobody any more (`EpisodeAutoAcknowledge`). `members` are
/// the states of its records, read again before anything is written. Whether it was
/// acknowledged now.
async fn acknowledge_with_its_records(
    pool: &PgPool,
    service: &PgService,
    tables: &EpisodeTables,
    row: &AutoResolveEpisodeRow,
    states: &[StateDefinition],
    members: &[Uuid],
) -> Result<bool, String> {
    let is_acknowledged = |state: Uuid| is_acknowledged_among(states, &state.to_string());
    let Some(acknowledged) = states.iter().find(|s| s.is_acknowledged_state) else {
        return Ok(false);
    };
    if row.current_state_id.is_some_and(is_acknowledged) || !row.is_answered(states, members) {
        return Ok(false);
    }
    let is_over = || async {
        let open = open_episode_state(pool, tables, row.ep_id, states).await?;
        Ok::<bool, String>(open.is_none_or(|state| state.is_some_and(is_acknowledged)))
    };
    // No record joins it between the look at them all and the write.
    let lock = RuleLocks::take([episode_membership_lock(tables.ep_table, row.ep_id)]).await;
    let acknowledged_now = async {
        let members = member_states(pool, tables, row.ep_id).await?;
        if is_over().await? || !row.is_answered(states, &members) {
            return Ok(false);
        }
        let write = EpisodeTimelineWrite {
            is_incident: tables.is_incident,
            tl_table_name: tables.tl_table,
            ep_col: tables.ep_col,
            tl_state_col: tables.tl_state_col,
            project_id: row.project_id,
            episode_id: row.ep_id,
            target_state_id: &acknowledged.id,
            root_cause: tables.all_acknowledged,
            notify_subscribers: tables.is_incident && row.is_visible_sp && !row.is_private,
        };
        let written = create_episode_timeline_via_service(service, write).await;
        // Somebody acknowledged or resolved it at the same moment.
        if written.is_err() && is_over().await? {
            return Ok(false);
        }
        written.map(|()| true)
    }
    .await;
    lock.release().await;
    acknowledged_now
}

/// An incident or an alert was acknowledged or resolved with `change`: acknowledges the open
/// episodes it is in whose other records are acknowledged too. What no change of a record
/// tells - one was deleted, or taken out of the episode - [`auto_resolve_episodes`] finds
/// within a minute.
pub(crate) async fn acknowledge_episodes_of(
    pool: &PgPool,
    service: &PgService,
    change: RecordStateChange,
) {
    let tables = match change.kind {
        TriggeredRecordKind::Incident => EpisodeTables::for_kind(true),
        TriggeredRecordKind::Alert => EpisodeTables::for_kind(false),
        TriggeredRecordKind::IncidentEpisode
        | TriggeredRecordKind::AlertEpisode
        | TriggeredRecordKind::TestPage => return,
    };
    let tell_failed = |error: &str, episode_id: Option<Uuid>| {
        tracing::error!(
            record_id = %change.record_id,
            project_id = %change.project_id,
            ?episode_id,
            error,
            "Could not acknowledge an episode with its records; the job that runs every minute does"
        );
    };
    let acknowledged: Result<(), String> = async {
        let states = load_state_definitions(pool, tables.state_table, change.project_id)
            .await
            .map_err(|e| e.to_string())?;
        let is_acknowledged = |state: Uuid| is_acknowledged_among(&states, &state.to_string());
        if !is_acknowledged(change.state_id)
            || change.previous_state_id.is_some_and(is_acknowledged)
        {
            return Ok(());
        }
        let of_record = format!(
            r#"ep."projectId" = $1
                 AND ep."_id" IN (SELECT m."{ep_col}" FROM "{member_table}" m
                                  WHERE m."projectId" = $1 AND m."{rec_col}" = $2
                                    AND m."deletedAt" IS NULL)"#,
            ep_col = tables.ep_col,
            member_table = tables.member_table,
            rec_col = tables.rec_col,
        );
        let sql = AutoResolveEpisodeRow::select(&tables, &of_record);
        let episodes = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(change.project_id)
            .bind(change.record_id)
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;
        for episode in &episodes {
            let episode = AutoResolveEpisodeRow::read(episode).map_err(|e| e.to_string())?;
            let acknowledged = async {
                let members = member_states(pool, &tables, episode.ep_id).await?;
                acknowledge_with_its_records(pool, service, &tables, &episode, &states, &members)
                    .await
            };
            if let Err(error) = acknowledged.await {
                tell_failed(&error, Some(episode.ep_id));
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = acknowledged {
        tell_failed(&error, None);
    }
}

/// Waits for the locks an episode is resolved under: its group's, then its own.
async fn take_resolution_locks(
    ep_table: &str,
    project_id: Uuid,
    ep_id: Uuid,
    grouping_rule_id: Option<Uuid>,
    grouping_key: Option<&str>,
) -> RuleLocks {
    let group = grouping_rule_id
        .zip(grouping_key.filter(|key| !key.is_empty()))
        .map(|(rule_id, key)| episode_grouping_lock(ep_table, project_id, rule_id, key));
    let episode = episode_membership_lock(ep_table, ep_id);
    RuleLocks::take(group.into_iter().chain([episode])).await
}

/// Re-checks under the locks of [`take_resolution_locks`] that the episode is still unresolved
/// and every non-deleted member is in a resolved state.
async fn recheck_all_members_resolved_under_lock(
    deps: &ExecutorDeps,
    tables: &EpisodeTables,
    ep_id: Uuid,
    states: &[StateDefinition],
) -> Result<bool, String> {
    let open = open_episode_state(&deps.pool, tables, ep_id, states).await?;
    if open.is_none() {
        return Ok(false);
    }
    let members = member_states(&deps.pool, tables, ep_id).await?;
    Ok(!members.is_empty()
        && members
            .iter()
            .all(|state| is_resolved_among(states, &state.to_string())))
}

async fn auto_resolve_single_episode(
    deps: &ExecutorDeps,
    tables: &EpisodeTables,
    row: &AutoResolveEpisodeRow,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let states = load_state_definitions(&deps.pool, tables.state_table, row.project_id)
        .await
        .map_err(|e| e.to_string())?;
    let Some(cur_sid) = row.current_state_id else {
        return Ok(false);
    };
    if is_resolved_among(&states, &cur_sid.to_string()) {
        return Ok(false);
    }

    let members = member_states(&deps.pool, tables, row.ep_id).await?;
    if members.is_empty() {
        if row.all_resolved_at.is_some() {
            tables.write_all_resolved_at(deps, row.ep_id, None).await?;
        }
        return Ok(false);
    }

    let any_unresolved = members
        .iter()
        .any(|sid| !is_resolved_among(&states, &sid.to_string()));

    if any_unresolved {
        if row.all_resolved_at.is_some() {
            tables.write_all_resolved_at(deps, row.ep_id, None).await?;
        }
        return acknowledge_with_its_records(
            &deps.pool,
            &deps.service,
            tables,
            row,
            &states,
            &members,
        )
        .await;
    }

    // All members are resolved (including custom states placed after Resolved).
    let resolved_since = match row.all_resolved_at {
        Some(ts) => ts,
        None => {
            (tables.write_all_resolved_at(deps, row.ep_id, Some(now))).await?;
            now
        }
    };

    if now < resolved_since + ChronoDuration::minutes(row.resolve_delay_minutes()) {
        return acknowledge_with_its_records(
            &deps.pool,
            &deps.service,
            tables,
            row,
            &states,
            &members,
        )
        .await;
    }

    let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
        return Ok(false);
    };

    // Held across both the member re-check and the PgService timeline write, so a member joining
    // at the same time is not left in a resolved episode.
    let locks = take_resolution_locks(
        tables.ep_table,
        row.project_id,
        row.ep_id,
        row.grouping_rule_id,
        row.grouping_key.as_deref(),
    )
    .await;

    if !recheck_all_members_resolved_under_lock(deps, tables, row.ep_id, &states).await? {
        locks.release().await;
        return Ok(false);
    }

    let write_res = create_episode_timeline_via_service(
        &deps.service,
        EpisodeTimelineWrite {
            is_incident: tables.is_incident,
            tl_table_name: tables.tl_table,
            ep_col: tables.ep_col,
            tl_state_col: tables.tl_state_col,
            project_id: row.project_id,
            episode_id: row.ep_id,
            target_state_id: &resolved_state.id,
            root_cause: tables.all_resolved,
            notify_subscribers: tables.is_incident && row.is_visible_sp && !row.is_private,
        },
    )
    .await;
    locks.release().await;
    write_res?;
    Ok(true)
}

pub async fn auto_resolve_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    is_incident: bool,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let tables = EpisodeTables::for_kind(is_incident);
    let mut after_id: Option<Uuid> = None;
    let mut transitioned = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let sql = AutoResolveEpisodeRow::select(
            &tables,
            r#"($1::uuid IS NULL OR ep."_id" > $1)
               ORDER BY ep."_id" ASC
               LIMIT $2"#,
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(after_id)
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let episode_row = AutoResolveEpisodeRow::read(row).map_err(failed)?;
            after_id = Some(episode_row.ep_id);
            if deadline.has_passed() {
                break;
            }

            match auto_resolve_single_episode(deps, &tables, &episode_row, now).await {
                Ok(true) => transitioned = transitioned.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        episode_id = %episode_row.ep_id,
                        project_id = %episode_row.project_id,
                        table = tables.ep_table,
                        error = %err,
                        "AutoResolve failed for episode; continuing with remaining episodes"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(transitioned)
}

// ============================================================================
// 2. Episode Resolve Inactive (`#14418` Finding 5)
// ============================================================================

/// Resolves open episodes whose `last*AddedAt` exceeds their grouping rule's
/// `inactivityTimeoutMinutes`:
/// - judges open state by state `order` (never re-resolving "Closed");
/// - acquires a PG advisory lock and re-checks `last*AddedAt` before resolving so an episode
///   receiving a fresh member is never wrongly resolved;
/// - transitions through `deps.service.create` on `*EpisodeStateTimeline`, letting hooks cascade
///   to open member incidents/alerts (releasing monitors, closing SLAs, telling subscribers).
pub async fn resolve_inactive_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    is_incident: bool,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let (
        ep_table,
        state_table,
        rule_table,
        ep_col,
        ep_state_col,
        ep_rule_col,
        last_added_col,
        tl_table,
        tl_state_col,
        no_new_record,
    ) = if is_incident {
        (
            "IncidentEpisode",
            "IncidentState",
            "IncidentGroupingRule",
            "incidentEpisodeId",
            "currentIncidentStateId",
            "incidentGroupingRuleId",
            "lastIncidentAddedAt",
            "IncidentEpisodeStateTimeline",
            "incidentStateId",
            EPISODE_RESOLVED_NO_NEW_INCIDENT,
        )
    } else {
        (
            "AlertEpisode",
            "AlertState",
            "AlertGroupingRule",
            "alertEpisodeId",
            "currentAlertStateId",
            "alertGroupingRuleId",
            "lastAlertAddedAt",
            "AlertEpisodeStateTimeline",
            "alertStateId",
            EPISODE_RESOLVED_NO_NEW_ALERT,
        )
    };

    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let sp_col = if is_incident {
            r#"COALESCE(ep."isVisibleOnStatusPage", FALSE) AS "isVisibleOnStatusPage""#
        } else {
            r#"FALSE AS "isVisibleOnStatusPage""#
        };
        let sql = format!(
            r#"SELECT ep."_id", ep."projectId", ep."{ep_state_col}" AS "currentStateId",
                      ep."{ep_rule_col}" AS "groupingRuleId",
                      ep."groupingKey" AS "groupingKey",
                      rule."inactivityTimeoutMinutes"::int AS "timeoutMins",
                      {sp_col},
                      COALESCE(ep."isPrivate", FALSE) AS "isPrivate"
               FROM "{ep_table}" AS ep
               INNER JOIN "{rule_table}" AS rule
                 ON rule."_id" = ep."{ep_rule_col}" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND ep."resolvedAt" IS NULL
                 AND COALESCE(rule."enableInactivityTimeout", FALSE) = TRUE
                 AND rule."inactivityTimeoutMinutes" IS NOT NULL
                 AND rule."inactivityTimeoutMinutes" > 0
                 AND COALESCE(ep."{last_added_col}", ep."createdAt")
                     + make_interval(mins => rule."inactivityTimeoutMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR ep."_id" > $2)
               ORDER BY ep."_id" ASC
               LIMIT $3"#
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(now)
            .bind(after_id)
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let ep_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(ep_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let current_state_id: Option<Uuid> = row.try_get("currentStateId").ok().flatten();
            let grouping_rule_id: Option<Uuid> = row.try_get("groupingRuleId").ok().flatten();
            let grouping_key: Option<String> = row.try_get("groupingKey").ok().flatten();
            let timeout_mins: i32 = row.try_get("timeoutMins").unwrap_or(0);
            let is_visible_sp: bool = row.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let is_private: bool = row.try_get("isPrivate").unwrap_or(false);

            let res: Result<bool, String> = async {
                let states = load_state_definitions(&deps.pool, state_table, project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(cur_sid) = current_state_id {
                    if is_resolved_among(&states, &cur_sid.to_string()) {
                        return Ok(false);
                    }
                }
                let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
                    return Ok(false);
                };

                // Held across both the activity re-check and the PgService timeline write, so a
                // member that joins at the same time wins.
                let locks = take_resolution_locks(
                    ep_table,
                    project_id,
                    ep_id,
                    grouping_rule_id,
                    grouping_key.as_deref(),
                )
                .await;

                type FreshInactiveRow = (Option<Uuid>, Option<DateTime<Utc>>, DateTime<Utc>);
                let fresh: Option<FreshInactiveRow> =
                    sqlx::query_as(sqlx::AssertSqlSafe(format!(
                        r#"SELECT "{ep_state_col}", "resolvedAt", COALESCE("{last_added_col}", "createdAt")
                           FROM "{ep_table}"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                    )))
                    .bind(ep_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                let still_inactive = match fresh {
                    Some((st, res_at, last_act)) => {
                        res_at.is_none()
                            && st.is_none_or(|s| !is_resolved_among(&states, &s.to_string()))
                            && last_act + ChronoDuration::minutes(i64::from(timeout_mins)) <= now
                    }
                    None => false,
                };
                if !still_inactive {
                    locks.release().await;
                    return Ok(false);
                }

                let write_res = create_episode_timeline_via_service(
                    &deps.service,
                    EpisodeTimelineWrite {
                        is_incident,
                        tl_table_name: tl_table,
                        ep_col,
                        tl_state_col,
                        project_id,
                        episode_id: ep_id,
                        target_state_id: &resolved_state.id,
                        root_cause: no_new_record,
                        notify_subscribers: is_incident && is_visible_sp && !is_private,
                    },
                )
                .await;
                locks.release().await;
                write_res?;
                Ok(true)
            }
            .await;

            match res {
                Ok(true) => resolved = resolved.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        episode_id = %ep_id,
                        project_id = %project_id,
                        table = ep_table,
                        error = %err,
                        "ResolveInactiveEpisodes failed for episode; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

struct EpisodeTimelineWrite<'a> {
    is_incident: bool,
    tl_table_name: &'a str,
    ep_col: &'a str,
    tl_state_col: &'a str,
    project_id: Uuid,
    episode_id: Uuid,
    target_state_id: &'a str,
    root_cause: &'a str,
    notify_subscribers: bool,
}

async fn create_episode_timeline_via_service(
    service: &PgService,
    write: EpisodeTimelineWrite<'_>,
) -> Result<(), String> {
    let EpisodeTimelineWrite {
        is_incident,
        tl_table_name,
        ep_col,
        tl_state_col,
        project_id,
        episode_id,
        target_state_id,
        root_cause,
        notify_subscribers,
    } = write;
    let tl_table = find_table(tl_table_name)
        .ok_or_else(|| format!("Table metadata missing for {tl_table_name}"))?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    row.insert(ep_col.to_string(), json!(episode_id.to_string()));
    row.insert(tl_state_col.to_string(), json!(target_state_id));
    row.insert("rootCause".to_string(), json!(root_cause));
    row.insert("isOwnerNotified".to_string(), json!(false));
    if is_incident {
        row.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            json!(notify_subscribers),
        );
        row.insert(
            "subscriberNotificationStatus".to_string(),
            json!(if notify_subscribers {
                "Pending"
            } else {
                "Skipped"
            }),
        );
    }
    service
        .create(tl_table, row, &root(), Vec::new())
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}
