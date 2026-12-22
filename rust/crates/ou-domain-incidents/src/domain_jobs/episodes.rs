//! Episode auto-resolve and inactivity resolution background jobs.

use super::*;

// ============================================================================
// 1. Episode Auto-Resolve & Auto-Acknowledge (`#14418` Finding 5)
// ============================================================================

/// Evaluates open alert or incident episodes using order-based state semantics:
/// - custom states placed after Resolved (e.g., "Closed") are treated as resolved;
/// - custom states placed after Acknowledged (e.g., "Investigating") are never moved back;
/// - transitions go through `deps.service.create` on `*EpisodeStateTimeline` so neighbor
///   `endsAt`, `resolvedAt`, feeds, on-call stop, and status page subscriber notifications run;
/// - per-episode failures are logged and isolated so remaining episodes still progress.
struct EpisodeAutoResolveTables {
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
}

impl EpisodeAutoResolveTables {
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
            }
        }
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

fn episode_resolution_lock_keys(
    ep_table: &str,
    project_id: Uuid,
    ep_id: Uuid,
    grouping_rule_id: Option<Uuid>,
    grouping_key: Option<&str>,
) -> Vec<i64> {
    let mut keys = Vec::with_capacity(2);
    if let (Some(rule_id), Some(gkey)) = (grouping_rule_id, grouping_key) {
        if !gkey.is_empty() {
            keys.push(episode_grouping_lock_key(project_id, rule_id, gkey));
        }
    }
    keys.push(episode_record_lock_key(ep_table, ep_id));
    keys
}

/// Re-checks under an already-held [`AdvisoryLockGuard`] that the episode is still unresolved
/// and every non-deleted member is in a resolved state.
async fn recheck_all_members_resolved_under_lock(
    deps: &ExecutorDeps,
    tables: &EpisodeAutoResolveTables,
    ep_id: Uuid,
    states: &[StateDefinition],
) -> Result<bool, String> {
    let ep_open: Option<(Option<Uuid>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{ep_state_col}", "resolvedAt"
               FROM "{ep_table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            ep_state_col = tables.ep_state_col,
            ep_table = tables.ep_table,
        )))
        .bind(ep_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|e| e.to_string())?;
    let still_open = match ep_open {
        Some((st, res_at)) => {
            res_at.is_none() && st.is_none_or(|s| !is_resolved_among(states, &s.to_string()))
        }
        None => false,
    };
    if !still_open {
        return Ok(false);
    }

    let recheck: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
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
    .fetch_all(&deps.pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(!recheck.is_empty()
        && recheck
            .iter()
            .all(|sid| is_resolved_among(states, &sid.to_string())))
}

async fn auto_resolve_single_episode(
    deps: &ExecutorDeps,
    tables: &EpisodeAutoResolveTables,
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

    let member_states: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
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
    .bind(row.ep_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|e| e.to_string())?;

    if member_states.is_empty() {
        if row.all_resolved_at.is_some() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        return Ok(false);
    }

    let any_unresolved = member_states
        .iter()
        .any(|sid| !is_resolved_among(&states, &sid.to_string()));
    let any_unacknowledged = member_states.iter().any(|sid| {
        let s = sid.to_string();
        !is_acknowledged_among(&states, &s) && !is_resolved_among(&states, &s)
    });

    if any_unresolved {
        if row.all_resolved_at.is_some() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        // Auto-acknowledge only when episode is not already at/past Acknowledged.
        if !any_unacknowledged && !is_acknowledged_among(&states, &cur_sid.to_string()) {
            if let Some(ack_state) = states.iter().find(|s| s.is_acknowledged_state) {
                let noun = if tables.is_incident {
                    "incidents"
                } else {
                    "alerts"
                };
                let cause = format!("All {noun} in this episode were acknowledged.");
                create_episode_timeline_via_service(
                    deps,
                    EpisodeTimelineWrite {
                        is_incident: tables.is_incident,
                        tl_table_name: tables.tl_table,
                        ep_col: tables.ep_col,
                        tl_state_col: tables.tl_state_col,
                        project_id: row.project_id,
                        episode_id: row.ep_id,
                        target_state_id: &ack_state.id,
                        starts_at: now,
                        root_cause: &cause,
                        notify_subscribers: tables.is_incident
                            && row.is_visible_sp
                            && !row.is_private,
                    },
                )
                .await?;
                return Ok(true);
            }
        }
        return Ok(false);
    }

    // All members are resolved (including custom states placed after Resolved).
    let resolved_since = match row.all_resolved_at {
        Some(ts) => ts,
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
            now
        }
    };

    let mut delay_mins = if row.enable_resolve_delay {
        i64::from(row.resolve_delay_mins.max(0))
    } else {
        0
    };
    if row.is_flapping && row.enable_flapping {
        delay_mins = delay_mins.max(i64::from(row.flapping_cooldown_mins.max(0)));
    }
    if now < resolved_since + ChronoDuration::minutes(delay_mins) {
        return Ok(false);
    }

    let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
        return Ok(false);
    };

    // Hold unified grouping + episode advisory locks ACROSS both the member re-check and the
    // PgService timeline write so a member joining concurrently cannot be stranded in a
    // Resolved episode.
    let lock_keys = episode_resolution_lock_keys(
        tables.ep_table,
        row.project_id,
        row.ep_id,
        row.grouping_rule_id,
        row.grouping_key.as_deref(),
    );
    let lock_guard = AdvisoryLockGuard::acquire(&deps.pool, &lock_keys)
        .await
        .map_err(|e| e.to_string())?;

    if !recheck_all_members_resolved_under_lock(deps, tables, row.ep_id, &states).await? {
        lock_guard.release().await;
        return Ok(false);
    }

    let noun = if tables.is_incident {
        "incidents"
    } else {
        "alerts"
    };
    let cause = format!("All {noun} in this episode were resolved.");
    let write_res = create_episode_timeline_via_service(
        deps,
        EpisodeTimelineWrite {
            is_incident: tables.is_incident,
            tl_table_name: tables.tl_table,
            ep_col: tables.ep_col,
            tl_state_col: tables.tl_state_col,
            project_id: row.project_id,
            episode_id: row.ep_id,
            target_state_id: &resolved_state.id,
            starts_at: now,
            root_cause: &cause,
            notify_subscribers: tables.is_incident && row.is_visible_sp && !row.is_private,
        },
    )
    .await;
    lock_guard.release().await;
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
    let tables = EpisodeAutoResolveTables::for_kind(is_incident);
    let mut after_id: Option<Uuid> = None;
    let mut transitioned = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let extra_select = if is_incident {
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

        let sql = format!(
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
                 AND ($1::uuid IS NULL OR ep."_id" > $1)
               ORDER BY ep."_id" ASC
               LIMIT $2"#,
            ep_state_col = tables.ep_state_col,
            all_resolved_col = tables.all_resolved_col,
            ep_table = tables.ep_table,
            rule_table = tables.rule_table,
            ep_rule_col = tables.ep_rule_col,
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
            let ep_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(ep_id);
            if deadline.has_passed() {
                break;
            }
            let episode_row = AutoResolveEpisodeRow {
                ep_id,
                project_id: row.try_get("projectId").map_err(failed)?,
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
            };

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

                // Hold unified grouping + episode advisory locks ACROSS both the activity re-check
                // and the PgService timeline write so concurrent joins win cleanly.
                let lock_keys = episode_resolution_lock_keys(
                    ep_table,
                    project_id,
                    ep_id,
                    grouping_rule_id,
                    grouping_key.as_deref(),
                );
                let lock_guard = AdvisoryLockGuard::acquire(&deps.pool, &lock_keys)
                    .await
                    .map_err(|e| e.to_string())?;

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
                    lock_guard.release().await;
                    return Ok(false);
                }

                let cause = format!(
                    "Episode auto-resolved after {timeout_mins} minutes of inactivity."
                );
                let write_res = create_episode_timeline_via_service(
                    deps,
                    EpisodeTimelineWrite {
                        is_incident,
                        tl_table_name: tl_table,
                        ep_col,
                        tl_state_col,
                        project_id,
                        episode_id: ep_id,
                        target_state_id: &resolved_state.id,
                        starts_at: now,
                        root_cause: &cause,
                        notify_subscribers: is_incident && is_visible_sp && !is_private,
                    },
                )
                .await;
                lock_guard.release().await;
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
    starts_at: DateTime<Utc>,
    root_cause: &'a str,
    notify_subscribers: bool,
}

async fn create_episode_timeline_via_service(
    deps: &ExecutorDeps,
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
        starts_at,
        root_cause,
        notify_subscribers,
    } = write;
    let tl_table = find_table(tl_table_name)
        .ok_or_else(|| format!("Table metadata missing for {tl_table_name}"))?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    row.insert(ep_col.to_string(), json!(episode_id.to_string()));
    row.insert(tl_state_col.to_string(), json!(target_state_id));
    row.insert("startsAt".to_string(), json!(starts_at.to_rfc3339()));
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
    deps.service
        .create(tl_table, row, &root(), Vec::new())
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}
