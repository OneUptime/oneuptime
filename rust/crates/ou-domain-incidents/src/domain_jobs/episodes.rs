//! Episodes that move by themselves: acknowledged and resolved with the records in them, and
//! resolved when none joined them for long enough.

use super::*;
use crate::episode_causes::{
    EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED, EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
    EPISODE_RESOLVED_ALL_ALERTS_RESOLVED, EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
    EPISODE_RESOLVED_NO_NEW_ALERT, EPISODE_RESOLVED_NO_NEW_INCIDENT,
};
use crate::escalation::TriggeredRecordKind;
use crate::hooks::MovedBy;
use crate::record_on_call::RecordStateChange;
use crate::rules::load_state_definitions;
use ou_db_pg::PgService;
use ou_runtime::job_failures::one_failed;
use sqlx::postgres::PgRow;
use sqlx::PgPool;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
static PAGE_MEMBER_SUMMARY_QUERIES: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static LOCKED_MEMBER_STATE_QUERIES: AtomicUsize = AtomicUsize::new(0);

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

#[derive(Clone)]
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
}

impl AutoResolveEpisodeRow {
    /// The open episodes of a kind that are `which` (of `ep`), as [`Self::read`] reads them.
    fn select(tables: &EpisodeTables, which: &str) -> String {
        let extra_select = if tables.is_incident {
            r#"FALSE AS "isFlapping",
               FALSE AS "enableFlappingDetection",
               0::int AS "flappingCooldownMinutes""#
        } else {
            r#"COALESCE(ep."isFlapping", FALSE) AS "isFlapping",
               COALESCE(rule."enableFlappingDetection", FALSE) AS "enableFlappingDetection",
               COALESCE(rule."flappingCooldownMinutes", 0)::int AS "flappingCooldownMinutes""#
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

    fn with_flapping(&self, is_flapping: bool) -> Self {
        Self {
            is_flapping,
            ..self.clone()
        }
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

/// Summarizes each episode's non-deleted member states for an entire page in a single `GROUP BY`
/// query: `(member_count, has_null_state, distinct_state_ids)`. Episodes with zero active members
/// are absent from the returned map (#21656).
async fn page_member_state_summaries(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_ids: &[Uuid],
) -> Result<HashMap<Uuid, (i64, bool, Vec<Uuid>)>, sqlx::Error> {
    if ep_ids.is_empty() {
        return Ok(HashMap::new());
    }
    #[cfg(test)]
    PAGE_MEMBER_SUMMARY_QUERIES.fetch_add(1, Ordering::Relaxed);
    let rows: Vec<(Uuid, i64, bool, Vec<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT m."{ep_col}" AS ep_id,
                  COUNT(*)::bigint AS member_count,
                  COALESCE(BOOL_OR(r."{rec_state_col}" IS NULL), FALSE) AS has_null_state,
                  COALESCE(
                      array_agg(DISTINCT r."{rec_state_col}")
                          FILTER (WHERE r."{rec_state_col}" IS NOT NULL),
                      '{{}}'::uuid[]
                  ) AS state_ids
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = ANY($1) AND m."deletedAt" IS NULL
           GROUP BY m."{ep_col}""#,
        ep_col = tables.ep_col,
        rec_state_col = tables.rec_state_col,
        member_table = tables.member_table,
        rec_table = tables.rec_table,
        rec_col = tables.rec_col,
    )))
    .bind(ep_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ep_id, count, has_null_state, state_ids)| {
            (ep_id, (count, has_null_state, state_ids))
        })
        .collect())
}

/// The states of the records in the episode.
async fn member_states(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_id: Uuid,
) -> Result<Vec<Uuid>, String> {
    #[cfg(test)]
    LOCKED_MEMBER_STATE_QUERIES.fetch_add(1, Ordering::Relaxed);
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

/// Who acknowledged the last of the records in the episode.
async fn last_to_acknowledge_a_member(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_id: Uuid,
) -> Result<MovedBy, String> {
    let last: Option<(Option<Uuid>, Option<String>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."acknowledgedByUserId", r."acknowledgedByActorType"
               FROM "{member_table}" m
               JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
               WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL
                 AND r."acknowledgedAt" IS NOT NULL
               ORDER BY r."acknowledgedAt" DESC
               LIMIT 1"#,
            member_table = tables.member_table,
            rec_table = tables.rec_table,
            rec_col = tables.rec_col,
            ep_col = tables.ep_col,
        )))
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    let (user_id, actor_type) = last.unwrap_or_default();
    Ok(MovedBy::named(user_id, actor_type))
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
/// that its own on-call policy pages nobody any more (`EpisodeAutoAcknowledge`): whoever
/// acknowledged the last of them has it. `members` are the states of its records, read again
/// before anything is written. Whether it was acknowledged now.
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
        let by = last_to_acknowledge_a_member(pool, tables, row.ep_id).await?;
        let write = EpisodeTimelineWrite {
            is_incident: tables.is_incident,
            tl_table_name: tables.tl_table,
            ep_col: tables.ep_col,
            tl_state_col: tables.tl_state_col,
            project_id: row.project_id,
            episode_id: row.ep_id,
            target_state_id: &acknowledged.id,
            root_cause: tables.all_acknowledged,
            by,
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

/// Fresh episode fields read under [`take_resolution_locks`] while it is still open.
struct LockedEpisodeSnapshot {
    all_resolved_at: Option<DateTime<Utc>>,
    is_flapping: bool,
}

/// Re-reads under [`take_resolution_locks`] whether the episode is still open, along with its
/// current `all*ResolvedAt` timestamp and flapping flag so stamping, clearing, and resolving all
/// decide from locked state (#13294, #21153).
async fn read_open_episode_under_lock(
    pool: &PgPool,
    tables: &EpisodeTables,
    ep_id: Uuid,
    states: &[StateDefinition],
) -> Result<Option<LockedEpisodeSnapshot>, String> {
    let flapping = if tables.is_incident {
        "FALSE"
    } else {
        r#"COALESCE("isFlapping", FALSE)"#
    };
    type FreshRow = (
        Option<Uuid>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        bool,
    );
    let row: Option<FreshRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{ep_state_col}", "resolvedAt", "{all_resolved_col}", {flapping}
           FROM "{ep_table}"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        ep_state_col = tables.ep_state_col,
        all_resolved_col = tables.all_resolved_col,
        ep_table = tables.ep_table,
    )))
    .bind(ep_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(row
        .filter(|(state, resolved_at, _, _)| {
            resolved_at.is_none()
                && state.is_none_or(|state| !is_resolved_among(states, &state.to_string()))
        })
        .map(
            |(_, _, all_resolved_at, is_flapping)| LockedEpisodeSnapshot {
                all_resolved_at,
                is_flapping,
            },
        ))
}

enum LockedAutoResolveOutcome {
    Resolved,
    Done,
    CheckAcknowledge {
        members: Vec<Uuid>,
        is_flapping: bool,
    },
}

async fn auto_resolve_single_episode(
    deps: &ExecutorDeps,
    tables: &EpisodeTables,
    row: &AutoResolveEpisodeRow,
    states: &[StateDefinition],
    member_summary: Option<&(i64, bool, Vec<Uuid>)>,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let Some(cur_sid) = row.current_state_id else {
        return Ok(false);
    };
    if is_resolved_among(states, &cur_sid.to_string()) {
        return Ok(false);
    }

    // Fast path without taking resolution locks or issuing per-episode queries when the
    // page-batched member summary shows no `all*ResolvedAt` write and no resolution transition.
    let (member_count, has_null_state, distinct_states) = match member_summary {
        Some((count, has_null_state, state_ids)) => (*count, *has_null_state, state_ids.as_slice()),
        None => (0, false, &[][..]),
    };
    if member_count == 0 {
        if row.all_resolved_at.is_none() {
            return Ok(false);
        }
    } else {
        let any_unresolved = has_null_state
            || distinct_states.is_empty()
            || distinct_states
                .iter()
                .any(|sid| !is_resolved_among(states, &sid.to_string()));
        if any_unresolved {
            if row.all_resolved_at.is_none() {
                return acknowledge_with_its_records(
                    &deps.pool,
                    &deps.service,
                    tables,
                    row,
                    states,
                    distinct_states,
                )
                .await;
            }
        } else if row
            .all_resolved_at
            .is_some_and(|ts| now < ts + ChronoDuration::minutes(row.resolve_delay_minutes()))
        {
            return acknowledge_with_its_records(
                &deps.pool,
                &deps.service,
                tables,
                row,
                states,
                distinct_states,
            )
            .await;
        }
    }

    // Held across the fresh state + member re-read, any all*ResolvedAt stamp/clear, and the
    // PgService timeline write, so a member joining concurrently never collides with a stale
    // timestamp or gets resolved with the episode (#13294, #21153).
    let locks = take_resolution_locks(
        tables.ep_table,
        row.project_id,
        row.ep_id,
        row.grouping_rule_id,
        row.grouping_key.as_deref(),
    )
    .await;

    let outcome: Result<LockedAutoResolveOutcome, String> = async {
        let Some(fresh) =
            read_open_episode_under_lock(&deps.pool, tables, row.ep_id, states).await?
        else {
            return Ok(LockedAutoResolveOutcome::Done);
        };
        let members = member_states(&deps.pool, tables, row.ep_id).await?;
        if members.is_empty() {
            if fresh.all_resolved_at.is_some() {
                tables.write_all_resolved_at(deps, row.ep_id, None).await?;
            }
            return Ok(LockedAutoResolveOutcome::Done);
        }
        let any_unresolved = members
            .iter()
            .any(|sid| !is_resolved_among(states, &sid.to_string()));
        if any_unresolved {
            if fresh.all_resolved_at.is_some() {
                tables.write_all_resolved_at(deps, row.ep_id, None).await?;
            }
            return Ok(LockedAutoResolveOutcome::CheckAcknowledge {
                members,
                is_flapping: fresh.is_flapping,
            });
        }

        // All members are resolved (including custom states placed after Resolved).
        let resolved_since = match fresh.all_resolved_at {
            Some(ts) => ts,
            None => {
                tables
                    .write_all_resolved_at(deps, row.ep_id, Some(now))
                    .await?;
                now
            }
        };

        let updated = row.with_flapping(fresh.is_flapping);
        if now < resolved_since + ChronoDuration::minutes(updated.resolve_delay_minutes()) {
            return Ok(LockedAutoResolveOutcome::CheckAcknowledge {
                members,
                is_flapping: fresh.is_flapping,
            });
        }

        let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
            return Ok(LockedAutoResolveOutcome::Done);
        };

        create_episode_timeline_via_service(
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
                by: MovedBy::default(),
            },
        )
        .await?;
        Ok(LockedAutoResolveOutcome::Resolved)
    }
    .await;
    locks.release().await;

    match outcome? {
        LockedAutoResolveOutcome::Resolved => Ok(true),
        LockedAutoResolveOutcome::Done => Ok(false),
        LockedAutoResolveOutcome::CheckAcknowledge {
            members,
            is_flapping,
        } => {
            let updated = row.with_flapping(is_flapping);
            acknowledge_with_its_records(
                &deps.pool,
                &deps.service,
                tables,
                &updated,
                states,
                &members,
            )
            .await
        }
    }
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
    let mut states_by_project: HashMap<Uuid, Vec<StateDefinition>> = HashMap::new();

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

        let mut page_rows = Vec::with_capacity(rows.len());
        let mut missing_projects: Vec<Uuid> = Vec::new();
        for row in &rows {
            let episode_row = AutoResolveEpisodeRow::read(row).map_err(failed)?;
            if !states_by_project.contains_key(&episode_row.project_id) {
                missing_projects.push(episode_row.project_id);
            }
            page_rows.push(episode_row);
        }

        missing_projects.sort();
        missing_projects.dedup();
        if !missing_projects.is_empty() {
            let loaded = load_state_definitions_for_projects(
                &deps.pool,
                tables.state_table,
                &missing_projects,
            )
            .await
            .map_err(failed)?;
            states_by_project.extend(loaded);
        }

        let candidate_ids: Vec<Uuid> = page_rows
            .iter()
            .filter(|episode_row| {
                let Some(cur_sid) = episode_row.current_state_id else {
                    return false;
                };
                let states = states_by_project
                    .get(&episode_row.project_id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                !is_resolved_among(states, &cur_sid.to_string())
            })
            .map(|episode_row| episode_row.ep_id)
            .collect();
        let member_summaries = page_member_state_summaries(&deps.pool, &tables, &candidate_ids)
            .await
            .map_err(failed)?;

        for episode_row in &page_rows {
            after_id = Some(episode_row.ep_id);
            if deadline.has_passed() {
                break;
            }
            let states = states_by_project
                .get(&episode_row.project_id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let summary = member_summaries.get(&episode_row.ep_id);

            match auto_resolve_single_episode(deps, &tables, episode_row, states, summary, now)
                .await
            {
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
                    one_failed("episodes", &err);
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
    let mut states_by_project: HashMap<Uuid, Vec<StateDefinition>> = HashMap::new();

    loop {
        if deadline.has_passed() {
            break;
        }
        let sql = format!(
            r#"SELECT ep."_id", ep."projectId", ep."{ep_state_col}" AS "currentStateId",
                      ep."{ep_rule_col}" AS "groupingRuleId",
                      ep."groupingKey" AS "groupingKey",
                      rule."inactivityTimeoutMinutes"::int AS "timeoutMins"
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

        let mut missing_projects: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.try_get::<Uuid, _>("projectId").ok())
            .filter(|pid| !states_by_project.contains_key(pid))
            .collect();
        missing_projects.sort();
        missing_projects.dedup();
        if !missing_projects.is_empty() {
            let loaded =
                load_state_definitions_for_projects(&deps.pool, state_table, &missing_projects)
                    .await
                    .map_err(failed)?;
            states_by_project.extend(loaded);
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
            let states = states_by_project
                .get(&project_id)
                .map(Vec::as_slice)
                .unwrap_or_default();

            let res: Result<bool, String> = async {
                if let Some(cur_sid) = current_state_id {
                    if is_resolved_among(states, &cur_sid.to_string()) {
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
                let locked_res: Result<bool, String> = async {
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
                                && st.is_none_or(|s| !is_resolved_among(states, &s.to_string()))
                                && last_act + ChronoDuration::minutes(i64::from(timeout_mins))
                                    <= now
                        }
                        None => false,
                    };
                    if !still_inactive {
                        return Ok(false);
                    }

                    create_episode_timeline_via_service(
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
                            by: MovedBy::default(),
                        },
                    )
                    .await?;
                    Ok(true)
                }
                .await;
                locks.release().await;
                locked_res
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
                    one_failed("episodes", &err);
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
    /// Whom it moves for: OneUptime itself, unless a person or something else acted.
    by: MovedBy,
}

/// Moves an episode as OneUptime. The job that tells status page subscribers of an incident
/// episode's state sees whether they may hear of it, and says why when they may not.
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
        by,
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
            json!(true),
        );
        row.insert("subscriberNotificationStatus".to_string(), json!("Pending"));
    }
    service
        .create_with(tl_table, by.line_along(row))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{register_model_hooks, IncidentsHookDeps};
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
    use std::sync::Arc;
    use std::time::Duration;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    const TEST_SECRET: &str = "episode-auto-resolve-lock-test-secret";

    fn build_service(pool: &PgPool) -> TestResult<PgService> {
        let mut hooks = PgHookRegistry::new();
        let base_deps = ModelHookDeps::default().with_postgres(pool.clone());
        register_base_model_hooks(&mut hooks, &base_deps)?;
        let inc_deps = IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(TEST_SECRET);
        register_model_hooks(&mut hooks, &inc_deps)?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: TEST_SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ))
    }

    async fn seed_alert_episode_fixture(
        pool: &PgPool,
        resolve_delay_minutes: i32,
        all_resolved_at: Option<DateTime<Utc>>,
    ) -> TestResult<(Uuid, Uuid, Uuid, Uuid, Uuid)> {
        let project_id = Uuid::new_v4();
        let created_state = Uuid::new_v4();
        let resolved_state = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        let rule_id = Uuid::new_v4();
        let ep_id = Uuid::new_v4();
        let alert1_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'LockCo', $2)"#,
        )
        .bind(project_id)
        .bind(format!("lockco-{}", project_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ($1, 1, $3, 'Triggered', '#ff0000', 1, true, false),
                      ($2, 1, $3, 'Resolved', '#00ff00', 3, false, true)"#,
        )
        .bind(created_state)
        .bind(resolved_state)
        .bind(project_id)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
        )
        .bind(sev_id)
        .bind(project_id)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "enableResolveDelay", "resolveDelayMinutes")
               VALUES ($1, 1, $2, 'DelayRule', 1, true, $3, $4)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .bind(resolve_delay_minutes > 0)
        .bind(resolve_delay_minutes)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "episodeNumber", "currentAlertStateId", "alertSeverityId", "alertGroupingRuleId", "groupingKey", "allAlertsResolvedAt", "alertCount", "isFlapping", "isManuallyCreated", "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
               VALUES ($1, 1, $2, 'Ep', 1, $3, $4, $5, 'key-1', $6, 1, FALSE, FALSE, FALSE, FALSE, 0)"#,
        )
        .bind(ep_id)
        .bind(project_id)
        .bind(created_state)
        .bind(sev_id)
        .bind(rule_id)
        .bind(all_resolved_at)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, 'Alert 1', 1, $3, $4)"#,
        )
        .bind(alert1_id)
        .bind(project_id)
        .bind(resolved_state)
        .bind(sev_id)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertEpisodeMember" ("_id", "version", "projectId", "alertEpisodeId", "alertId", "addedBy", "isFirstMembership", "isOwnerNotifiedOfAlertAdded")
               VALUES ($1, 1, $2, $3, $4, 'rule', true, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ep_id)
        .bind(alert1_id)
        .execute(pool)
        .await?;

        Ok((project_id, ep_id, created_state, resolved_state, sev_id))
    }

    async fn add_open_alert_member(
        pool: &PgPool,
        project_id: Uuid,
        ep_id: Uuid,
        created_state: Uuid,
        sev_id: Uuid,
        number: i32,
    ) -> TestResult {
        let alert_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, 'Alert active', $3, $4, $5)"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(number)
        .bind(created_state)
        .bind(sev_id)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertEpisodeMember" ("_id", "version", "projectId", "alertEpisodeId", "alertId", "addedBy", "isFirstMembership", "isOwnerNotifiedOfAlertAdded")
               VALUES ($1, 1, $2, $3, $4, 'rule', false, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ep_id)
        .bind(alert_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Regression test for #21153 (#13294): every `all*ResolvedAt` stamp and every resolution
    /// transition in `auto_resolve_episodes` must wait for the episode's membership lock and
    /// re-read both members and `all*ResolvedAt` under it.
    #[tokio::test]
    async fn auto_resolve_stamps_and_resolves_only_under_episode_membership_lock() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let service = Arc::new(build_service(&pool)?);
        let deps = Arc::new(ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(LocalCacheBackend::new(1_000)),
        ));

        // 1. Delayed auto-resolve: while another worker holds the episode membership lock,
        //    auto-resolve must not stamp allAlertsResolvedAt before acquiring the lock, and once
        //    an active member joins under the lock, allAlertsResolvedAt must remain NULL.
        let (p1, ep1, created1, resolved1, sev1) =
            seed_alert_episode_fixture(&pool, 10, None).await?;
        let held = RuleLocks::take([episode_membership_lock("AlertEpisode", ep1)]).await;
        let d1 = Arc::clone(&deps);
        let job1 = tokio::spawn(async move {
            auto_resolve_episodes(
                &d1,
                &JobDeadline::with_timeout(Duration::from_secs(30)),
                false,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let stamped_while_locked: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "allAlertsResolvedAt" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(ep1)
        .fetch_one(&pool)
        .await?;
        assert!(
            stamped_while_locked.is_none(),
            "auto-resolve must not stamp allAlertsResolvedAt before holding episode_membership_lock"
        );
        add_open_alert_member(&pool, p1, ep1, created1, sev1, 2).await?;
        held.release().await;
        assert_eq!(job1.await??, 0);

        let (state1, resolved_at1, all_res1): (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
            sqlx::query_as(
                r#"SELECT "currentAlertStateId", "resolvedAt", "allAlertsResolvedAt"
               FROM "AlertEpisode" WHERE "_id" = $1"#,
            )
            .bind(ep1)
            .fetch_one(&pool)
            .await?;
        assert_ne!(state1, resolved1);
        assert!(resolved_at1.is_none());
        assert!(
            all_res1.is_none(),
            "allAlertsResolvedAt must stay NULL when an active alert joined under the lock"
        );

        // 2. Zero-delay auto-resolve: an active alert joining while the lock is held must prevent
        //    both resolution and any stale allAlertsResolvedAt stamp.
        let (p2, ep2, created2, resolved2, sev2) =
            seed_alert_episode_fixture(&pool, 0, None).await?;
        let held2 = RuleLocks::take([episode_membership_lock("AlertEpisode", ep2)]).await;
        let d2 = Arc::clone(&deps);
        let job2 = tokio::spawn(async move {
            auto_resolve_episodes(
                &d2,
                &JobDeadline::with_timeout(Duration::from_secs(30)),
                false,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let stamped2: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "allAlertsResolvedAt" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(ep2)
        .fetch_one(&pool)
        .await?;
        assert!(
            stamped2.is_none(),
            "zero-delay auto-resolve must not stamp allAlertsResolvedAt outside the lock"
        );
        add_open_alert_member(&pool, p2, ep2, created2, sev2, 2).await?;
        held2.release().await;
        assert_eq!(job2.await??, 0);

        let (state2, resolved_at2, all_res2): (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
            sqlx::query_as(
                r#"SELECT "currentAlertStateId", "resolvedAt", "allAlertsResolvedAt"
               FROM "AlertEpisode" WHERE "_id" = $1"#,
            )
            .bind(ep2)
            .fetch_one(&pool)
            .await?;
        assert_ne!(state2, resolved2);
        assert!(resolved_at2.is_none());
        assert!(
            all_res2.is_none(),
            "zero-delay abort must not leave a stale allAlertsResolvedAt stamped on an open episode"
        );

        // 3. Stale pre-lock allAlertsResolvedAt cleared under the lock: even if all members are
        //    resolved again when the lock is released, re-reading NULL allAlertsResolvedAt under
        //    the lock must start a fresh resolve-delay window instead of resolving immediately.
        let stale_stamp = Utc::now() - ChronoDuration::minutes(30);
        let (_p3, ep3, _created3, resolved3, _sev3) =
            seed_alert_episode_fixture(&pool, 10, Some(stale_stamp)).await?;
        let held3 = RuleLocks::take([episode_membership_lock("AlertEpisode", ep3)]).await;
        let before_job3 = Utc::now();
        let d3 = Arc::clone(&deps);
        let job3 = tokio::spawn(async move {
            auto_resolve_episodes(
                &d3,
                &JobDeadline::with_timeout(Duration::from_secs(30)),
                false,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        sqlx::query(r#"UPDATE "AlertEpisode" SET "allAlertsResolvedAt" = NULL WHERE "_id" = $1"#)
            .bind(ep3)
            .execute(&pool)
            .await?;
        held3.release().await;
        assert_eq!(job3.await??, 0);

        let (state3, resolved_at3, all_res3): (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
            sqlx::query_as(
                r#"SELECT "currentAlertStateId", "resolvedAt", "allAlertsResolvedAt"
               FROM "AlertEpisode" WHERE "_id" = $1"#,
            )
            .bind(ep3)
            .fetch_one(&pool)
            .await?;
        assert_ne!(
            state3, resolved3,
            "episode whose allAlertsResolvedAt was cleared before the lock must not resolve immediately"
        );
        assert!(resolved_at3.is_none());
        assert!(
            all_res3.is_some_and(|ts| ts >= before_job3 - ChronoDuration::seconds(2)),
            "fresh allAlertsResolvedAt should be stamped under the lock, got {all_res3:?}"
        );

        pool.close().await;
        Ok(())
    }

    async fn table_scans(pool: &PgPool, relname: &str) -> Result<i64, sqlx::Error> {
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(pool)
            .await?;
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(pool)
            .await?;
        sqlx::query_scalar(
            r#"SELECT COALESCE(seq_scan, 0) + COALESCE(idx_scan, 0)
               FROM pg_stat_user_tables
               WHERE relname = $1"#,
        )
        .bind(relname)
        .fetch_one(pool)
        .await
    }

    /// `auto_resolve_episodes` and `check_sla_breaches` must load project states once per project
    /// and batch episode member reads per page instead of querying per open episode or SLA
    /// (#21656).
    #[tokio::test]
    async fn auto_resolve_episodes_and_check_sla_breaches_batch_reads_per_page(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (pg, seed_pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Batch Perf', 'batch-perf')"#,
        )
        .bind(project_id)
        .execute(&seed_pool)
        .await?;

        let alert_created = Uuid::new_v4();
        let alert_resolved = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertState"
               ("_id", "version", "projectId", "name", "color", "order",
                "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES
                 ($1, 1, $3, 'Created', '#ff0000', 1, TRUE, FALSE, FALSE),
                 ($2, 1, $3, 'Resolved', '#00ff00', 3, FALSE, FALSE, TRUE)"#,
        )
        .bind(alert_created)
        .bind(alert_resolved)
        .bind(project_id)
        .execute(&seed_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
        )
        .bind(alert_sev)
        .bind(project_id)
        .execute(&seed_pool)
        .await?;

        // Seed 25 open alert episodes in the same project: 15 empty, 9 with an open alert, and
        // 1 whose sole alert is already resolved (so it transitions to Resolved).
        let mut resolved_ep = Uuid::nil();
        for idx in 0..25_i32 {
            let ep_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AlertEpisode"
                   ("_id", "version", "projectId", "title", "episodeNumber",
                    "episodeNumberWithPrefix", "currentAlertStateId", "alertSeverityId",
                    "alertCount", "isManuallyCreated", "isPrivate",
                    "isOwnerNotifiedOfEpisodeCreation", "isOnCallPolicyExecuted",
                    "isFlapping", "reopenCount", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 0, FALSE, FALSE, FALSE, FALSE,
                           FALSE, 0, 'System', NOW(), NOW())"#,
            )
            .bind(ep_id)
            .bind(project_id)
            .bind(format!("Episode {idx}"))
            .bind(idx + 1)
            .bind(format!("#{idx}"))
            .bind(alert_created)
            .bind(alert_sev)
            .execute(&seed_pool)
            .await?;

            if idx >= 15 {
                let alert_state = if idx == 24 {
                    resolved_ep = ep_id;
                    alert_resolved
                } else {
                    alert_created
                };
                add_open_alert_member(
                    &seed_pool,
                    project_id,
                    ep_id,
                    alert_state,
                    alert_sev,
                    idx + 1,
                )
                .await
                .map_err(|err| err.to_string())?;
            }
        }

        // Seed 25 open IncidentSla rows in the same project (still On Track).
        let inc_created = Uuid::new_v4();
        let inc_resolved = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES
                 ($1, 1, $3, 'Created', 'created', '#ff0000', 1, TRUE, FALSE, FALSE),
                 ($2, 1, $3, 'Resolved', 'resolved', '#00ff00', 3, FALSE, FALSE, TRUE)"#,
        )
        .bind(inc_created)
        .bind(inc_resolved)
        .bind(project_id)
        .execute(&seed_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
        )
        .bind(inc_sev)
        .bind(project_id)
        .execute(&seed_pool)
        .await?;
        let sla_rule = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSlaRule"
               ("_id", "version", "projectId", "name", "order", "isEnabled",
                "responseTimeInMinutes", "resolutionTimeInMinutes")
               VALUES ($1, 1, $2, 'High SLA', 1, TRUE, 120, 360)"#,
        )
        .bind(sla_rule)
        .bind(project_id)
        .execute(&seed_pool)
        .await?;
        for idx in 0..25_i32 {
            let inc_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Incident"
                   ("_id", "version", "projectId", "title", "slug", "incidentNumber",
                    "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId",
                    "declaredAt", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), 'System', NOW(), NOW())"#,
            )
            .bind(inc_id)
            .bind(project_id)
            .bind(format!("Incident {idx}"))
            .bind(format!("inc-{idx}-{inc_id}"))
            .bind(idx + 1)
            .bind(format!("#{idx}"))
            .bind(inc_created)
            .bind(inc_sev)
            .execute(&seed_pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentSla"
                   ("_id", "version", "projectId", "incidentId", "incidentSlaRuleId", "slaStartedAt",
                    "responseDeadline", "resolutionDeadline", "status",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, NOW(), NOW() + INTERVAL '2 hours',
                           NOW() + INTERVAL '6 hours', 'On Track', 'System', NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(inc_id)
            .bind(sla_rule)
            .execute(&seed_pool)
            .await?;
        }
        seed_pool.close().await;

        let single_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(pg.url())
            .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(single_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            single_pool.clone(),
            service,
            Arc::new(LocalCacheBackend::new(64)),
        );

        let alert_state_before = table_scans(&single_pool, "AlertState").await?;
        let batch_member_before = PAGE_MEMBER_SUMMARY_QUERIES.load(Ordering::Relaxed);
        let per_ep_member_before = LOCKED_MEMBER_STATE_QUERIES.load(Ordering::Relaxed);
        let transitioned = auto_resolve_episodes(
            &deps,
            &JobDeadline::with_timeout(Duration::from_secs(30)),
            false,
        )
        .await?;
        let alert_state_delta = table_scans(&single_pool, "AlertState").await? - alert_state_before;
        let batch_member_delta =
            PAGE_MEMBER_SUMMARY_QUERIES.load(Ordering::Relaxed) - batch_member_before;
        let per_ep_member_delta =
            LOCKED_MEMBER_STATE_QUERIES.load(Ordering::Relaxed) - per_ep_member_before;

        assert_eq!(
            transitioned, 1,
            "only the resolved episode should transition"
        );
        // Open-episode query JOIN + 1 batched state-definition read + 1 transition reference check
        // (constant O(1) across 25 episodes, vs 25+ unbatched reads).
        assert!(
            alert_state_delta <= 4,
            "AlertState must be read in O(1) per page, not per episode (delta={alert_state_delta})"
        );
        assert!(
            (1..=2).contains(&batch_member_delta),
            "page_member_state_summaries must batch all 25 episodes into one query (delta={batch_member_delta})"
        );
        assert!(
            per_ep_member_delta <= 3,
            "per-episode member_states must run only for episodes actually resolving, not all 25 (delta={per_ep_member_delta})"
        );
        let timeline_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AlertEpisodeStateTimeline"
               WHERE "alertEpisodeId" = $1 AND "alertStateId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(resolved_ep)
        .bind(alert_resolved)
        .fetch_one(&single_pool)
        .await?;
        assert_eq!(timeline_count, 1);

        let inc_state_before = table_scans(&single_pool, "IncidentState").await?;
        let sla_updated =
            check_sla_breaches(&deps, &JobDeadline::with_timeout(Duration::from_secs(30))).await?;
        let inc_state_delta = table_scans(&single_pool, "IncidentState").await? - inc_state_before;
        assert_eq!(sla_updated, 0);
        assert!(
            inc_state_delta <= 2,
            "IncidentState must be read once per project across all open SLAs (delta={inc_state_delta})"
        );

        single_pool.close().await;
        Ok(())
    }
}
