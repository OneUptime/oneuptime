//! Incident SLA rules and unresolved reminder rules.

use super::*;
use crate::sla_breach_notice::MissedDeadline;
use futures::{stream, StreamExt};
use ou_db_pg::{announce_update, UpdateBy};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::owner_notifications::reminders::RemindedUntil;
use serde::{Deserialize, Serialize};

// ============================================================================
// 4. Incident SLA Rules & State Transitions
// ============================================================================

struct LoadedSlaRule {
    id: Uuid,
    response_time_in_minutes: Option<i64>,
    resolution_time_in_minutes: Option<i64>,
    at_risk_threshold_in_percentage: Option<i32>,
}

async fn find_matching_sla_rule(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<LoadedSlaRule>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "responseTimeInMinutes", "resolutionTimeInMinutes",
                  "atRiskThresholdInPercentage", "criteria",
                  "incidentTitlePattern", "incidentDescriptionPattern"
           FROM "IncidentSlaRule"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSlaRule", e))?;
    if rows.is_empty() {
        return Ok(None);
    }

    let Some(subject) =
        load_rule_subject(pool, RuleRecordKind::Incident, project_id, incident_id).await?
    else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("IncidentSlaRule._id", e))?,
        );
    }

    let sevs = load_rule_join_sets(
        pool,
        "IncidentSlaRuleIncidentSeverity",
        "incidentSlaRuleId",
        "incidentSeverityId",
        &rule_ids,
    )
    .await?;
    let labels = load_rule_join_sets(
        pool,
        "IncidentSlaRuleIncidentLabel",
        "incidentSlaRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons = load_rule_join_sets(
        pool,
        "IncidentSlaRuleMonitor",
        "incidentSlaRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels = load_rule_join_sets(
        pool,
        "IncidentSlaRuleMonitorLabel",
        "incidentSlaRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    let evaluation = RuleEvaluation::of("IncidentSlaRule", Some(subject.project_id));
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSlaRule.id", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&id).cloned().unwrap_or_default(),
            label_ids: labels.get(&id).cloned().unwrap_or_default(),
            monitor_ids: mons.get(&id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels.get(&id).cloned().unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("incidentTitlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("incidentDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if evaluation.matches(|| matches_rule(&filter, &subject)) {
            return Ok(Some(LoadedSlaRule {
                id,
                response_time_in_minutes: row
                    .try_get::<Option<i32>, _>("responseTimeInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                resolution_time_in_minutes: row
                    .try_get::<Option<i32>, _>("resolutionTimeInMinutes")
                    .ok()
                    .flatten()
                    .map(i64::from),
                at_risk_threshold_in_percentage: row
                    .try_get::<Option<i32>, _>("atRiskThresholdInPercentage")
                    .ok()
                    .flatten(),
            }));
        }
    }
    Ok(None)
}

/// Starts the first matching `IncidentSlaRule` on a newly created incident (idempotent).
pub async fn start_sla_for_incident(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<Uuid>, DomainError> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentSla"
           WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.existing", e))?;
    if existing.is_some() {
        return Ok(existing);
    }

    let Some(rule) = find_matching_sla_rule(pool, project_id, incident_id).await? else {
        return Ok(None);
    };

    let inc_times: Option<(Option<DateTime<Utc>>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "declaredAt", "createdAt"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("Incident.sla_times", e))?;
    let Some((declared_at, created_at)) = inc_times else {
        return Ok(None);
    };

    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    let tl_rows = read_timeline_of(pool, project_id, incident_id).await?;
    let now = Utc::now();
    let start = IncidentSlaEngine::compute_start(
        declared_at,
        created_at,
        rule.response_time_in_minutes,
        rule.resolution_time_in_minutes,
        IncidentSlaEngine::get_responded_at(&tl_rows, &states),
        IncidentSlaEngine::get_resolved_at(&tl_rows, &states),
        now,
    );

    create_sla(service, project_id, incident_id, &rule, start).await
}

/// An incident's state timeline, as its SLA reads it.
async fn read_timeline_of(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Vec<StateTimelineRow>, DomainError> {
    let lines: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "incidentStateId", "startsAt"
           FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC NULLS LAST, "createdAt" ASC"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentStateTimeline.sla", e))?;
    let lines = lines.into_iter().filter_map(|(state_id, starts_at)| {
        Some(StateTimelineRow {
            state_id: state_id.to_string(),
            starts_at: starts_at?,
        })
    });
    Ok(lines.collect())
}

/// Starts a new SLA of an incident that is open again since `at`, as the row that resolved it was
/// deleted: `from` is the state of that row, `to` the one the incident is in now. No move goes
/// back up the list of states, so this is how a person opens an incident again. Node gave it no
/// new SLA, though the guide says that it gets one. The rule is the one that matches now, the
/// deadlines count from `at`, and what the incident had stays as it was. An incident that is back
/// in a state that counts as acknowledged is responded to already.
pub(crate) async fn start_sla_if_reopened(
    pool: &PgPool,
    service: &PgService,
    (project_id, incident_id): (Uuid, Uuid),
    (from, to): (&str, &str),
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    if !is_resolved_among(&states, from) || is_resolved_among(&states, to) {
        return Ok(());
    }
    let Some(rule) = find_matching_sla_rule(pool, project_id, incident_id).await? else {
        return Ok(());
    };
    let start = IncidentSlaEngine::compute_start(
        Some(at),
        at,
        rule.response_time_in_minutes,
        rule.resolution_time_in_minutes,
        is_acknowledged_among(&states, to).then_some(at),
        None,
        at,
    );
    create_sla(service, project_id, incident_id, &rule, start).await?;
    Ok(())
}

/// Writes an incident's SLA by `rule`, and answers with its id.
async fn create_sla(
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
    rule: &LoadedSlaRule,
    start: IncidentSlaStart,
) -> Result<Option<Uuid>, DomainError> {
    let Some(sla_table) = ou_db_pg::metadata::find_table("IncidentSla") else {
        return Err(DomainError::Internal(
            "IncidentSla table not found in metadata.".to_string(),
        ));
    };

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("incidentId".to_string(), json!(incident_id.to_string()));
    data.insert("incidentSlaRuleId".to_string(), json!(rule.id.to_string()));
    data.insert(
        "slaStartedAt".to_string(),
        json!(start.sla_started_at.to_rfc3339()),
    );
    if let Some(d) = start.response_deadline {
        data.insert("responseDeadline".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.resolution_deadline {
        data.insert("resolutionDeadline".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.responded_at {
        data.insert("respondedAt".to_string(), json!(d.to_rfc3339()));
    }
    if let Some(d) = start.resolved_at {
        data.insert("resolvedAt".to_string(), json!(d.to_rfc3339()));
    }
    data.insert(
        "status".to_string(),
        serde_json::to_value(start.status).unwrap_or_else(|_| json!("On Track")),
    );

    let created = service
        .create(sla_table, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    Ok(created_id)
}

/// Updates open `IncidentSla` records when an incident changes state:
/// - sets `respondedAt` when it is acknowledged for the first time (`is_acknowledged_among`);
/// - sets `resolvedAt` and final `status` (`Met` / `Response Breached` / `Resolution Breached`)
///   when entering a resolved state (judged by state `order`).
///
/// Both are when the incident's timeline says, which may be of an earlier change that could not
/// write them, and `starts_at` where it says nothing.
pub async fn on_incident_state_changed_sla(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    new_state_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let states = load_state_definitions(pool, "IncidentState", project_id).await?;
    let new_state_str = new_state_id.to_string();
    let is_resolved = is_resolved_among(&states, &new_state_str);
    if !is_acknowledged_among(&states, &new_state_str) {
        return Ok(());
    }

    let sla_rows = sqlx::query(
        r#"SELECT "_id", "incidentSlaRuleId", "slaStartedAt",
                  "responseDeadline", "resolutionDeadline",
                  "respondedAt", "resolvedAt", "status"
           FROM "IncidentSla"
           WHERE "projectId" = $1
             AND "incidentId" = $2
             AND "deletedAt" IS NULL
             AND "resolvedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.open_for_state_change", e))?;
    if sla_rows.is_empty() {
        return Ok(());
    }
    let timeline = read_timeline_of(pool, project_id, incident_id).await?;
    let was_responded_at = IncidentSlaEngine::get_responded_at(&timeline, &states);
    let was_resolved_at = IncidentSlaEngine::get_resolved_at(&timeline, &states);

    for row in sla_rows {
        let sla_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSla._id", e))?;
        let rule_id: Uuid = row
            .try_get("incidentSlaRuleId")
            .map_err(|e| pg_failed("IncidentSla.rule_id", e))?;
        let sla_started_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("slaStartedAt")
            .ok()
            .flatten()
            .unwrap_or(starts_at);
        let response_deadline: Option<DateTime<Utc>> =
            row.try_get("responseDeadline").ok().flatten();
        let resolution_deadline: Option<DateTime<Utc>> =
            row.try_get("resolutionDeadline").ok().flatten();
        let responded_at: Option<DateTime<Utc>> = row.try_get("respondedAt").ok().flatten();
        let status_str: String = row
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_else(|| "On Track".to_string());
        let status: IncidentSlaStatus = serde_json::from_value(Value::String(status_str.clone()))
            .unwrap_or(IncidentSlaStatus::OnTrack);

        let mut rec = IncidentSlaRecord {
            id: sla_id.to_string(),
            project_id: project_id.to_string(),
            incident_id: incident_id.to_string(),
            incident_sla_rule_id: rule_id.to_string(),
            sla_started_at,
            response_deadline,
            resolution_deadline,
            responded_at,
            resolved_at: None,
            status,
        };

        let mut changed =
            IncidentSlaEngine::mark_responded(&mut rec, was_responded_at.unwrap_or(starts_at));
        if is_resolved {
            IncidentSlaEngine::mark_resolved(&mut rec, was_resolved_at.unwrap_or(starts_at));
            changed = true;
        }
        if !changed {
            continue;
        }
        let next_status = serde_json::to_value(rec.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "On Track".to_string());
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "respondedAt" = $2,
                   "resolvedAt" = $3,
                   "status" = $4,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sla_id)
        .bind(rec.responded_at)
        .bind(rec.resolved_at)
        .bind(&next_status)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("IncidentSla.update_state", e))?;
        let written: Vec<&str> = [
            ("respondedAt", rec.responded_at != responded_at),
            ("resolvedAt", rec.resolved_at.is_some()),
            ("status", next_status != status_str),
        ]
        .into_iter()
        .filter_map(|(column, is_new)| is_new.then_some(column))
        .collect();
        announce_update("IncidentSla", &[sla_id], &written).await;
    }
    Ok(())
}

/// How often an incident's SLA is read anew when something else changed it as it was to move to
/// another rule.
const SLA_MOVE_TRIES: usize = 5;

/// Moves an incident's open SLA to the rule that matches it now that its severity is another, its
/// deadlines counted from when the SLA started (`IncidentSlaService.recalculateDeadlines`), and
/// its status worked out from them. Node left the status as it was. Only a new incident, or one
/// that is open again, starts an SLA.
pub async fn recalculate_sla_for_incident(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<(), DomainError> {
    for _ in 0..SLA_MOVE_TRIES {
        if move_open_slas(pool, service, project_id, incident_id).await? {
            return Ok(());
        }
    }
    Err(DomainError::Internal(format!(
        "The SLA of incident {incident_id} was changed each time it was to move to another rule."
    )))
}

/// Moves the open SLAs of [`recalculate_sla_for_incident`]. `false` when one of them, which stays
/// as it is, was changed since it was read: the check for missed deadlines was quicker, or
/// somebody acknowledged or resolved the incident.
async fn move_open_slas(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<bool, DomainError> {
    let open_slas = sqlx::query(
        r#"SELECT "_id", "version", "incidentSlaRuleId", "slaStartedAt",
                  "responseDeadline", "resolutionDeadline", "respondedAt", "status",
                  "breachNotificationSentAt"
           FROM "IncidentSla"
           WHERE "projectId" = $1
             AND "incidentId" = $2
             AND "deletedAt" IS NULL
             AND "resolvedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSla.recalc_load", e))?;

    if open_slas.is_empty() {
        return Ok(true);
    }

    let Some(matched) = find_matching_sla_rule(pool, project_id, incident_id).await? else {
        return Ok(true);
    };
    let table = find_table("IncidentSla")
        .ok_or_else(|| DomainError::Internal("There is no table of SLAs.".to_string()))?;
    let mut is_done = true;
    for row in open_slas {
        let sla_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("IncidentSla.recalc._id", e))?;
        let version: i32 = row
            .try_get("version")
            .map_err(|e| pg_failed("IncidentSla.recalc.version", e))?;
        let current_rule_id: Uuid = row
            .try_get("incidentSlaRuleId")
            .map_err(|e| pg_failed("IncidentSla.recalc.rule_id", e))?;
        let now = Utc::now();
        let sla_started_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("slaStartedAt")
            .ok()
            .flatten()
            .unwrap_or(now);
        let status: Option<String> = row.try_get("status").ok().flatten();
        let first_told_at: Option<DateTime<Utc>> =
            row.try_get("breachNotificationSentAt").ok().flatten();
        let before = IncidentSlaRecord {
            id: sla_id.to_string(),
            project_id: project_id.to_string(),
            incident_id: incident_id.to_string(),
            incident_sla_rule_id: current_rule_id.to_string(),
            sla_started_at,
            response_deadline: row.try_get("responseDeadline").ok().flatten(),
            resolution_deadline: row.try_get("resolutionDeadline").ok().flatten(),
            responded_at: row.try_get("respondedAt").ok().flatten(),
            resolved_at: None,
            status: serde_json::from_value(json!(status)).unwrap_or(IncidentSlaStatus::OnTrack),
        };
        let mut sla = before.clone();
        if !IncidentSlaEngine::recalculate_deadlines(
            &mut sla,
            &matched.id.to_string(),
            matched.response_time_in_minutes,
            matched.resolution_time_in_minutes,
        ) {
            continue;
        }
        let at_risk = matched.at_risk_threshold_in_percentage;
        let check = IncidentSlaEngine::status_by_deadlines(&sla, at_risk, now);
        // The owners are told of a deadline that has passed by now, unless they were told that the
        // SLA missed the one it had.
        let missed = check
            .breach_type
            .filter(|missed| !IncidentSlaEngine::was_told_of(&before, *missed, first_told_at));
        let missed = missed.map(|missed| MissedDeadline::new(sla_id, &sla, missed, now));

        let mut columns = Map::from_iter([
            ("incidentSlaRuleId".to_string(), json!(matched.id)),
            ("responseDeadline".to_string(), json!(sla.response_deadline)),
            (
                "resolutionDeadline".to_string(),
                json!(sla.resolution_deadline),
            ),
        ]);
        if check.new_status != before.status {
            columns.insert("status".to_string(), json!(check.new_status));
        }
        let as_it_was = Map::from_iter([
            ("_id".to_string(), json!(sla_id)),
            ("version".to_string(), json!(version)),
        ]);
        let mut write = UpdateBy::new(as_it_was, columns, InteractionProps::root_no_hooks());
        write.limit = 1;
        write
            .jobs
            .extend(missed.map(|missed| (sla_id, missed.job())));
        is_done &= service.update_by(table, write).await? > 0;
    }
    Ok(is_done)
}

// ============================================================================
// 6. Unresolved Reminder Rules (`*ReminderRuleService`)
// ============================================================================

/// How many records have their next reminder worked out at the same time.
const WORKED_OUT_AT_ONCE: usize = 8;

/// Which record family a reminder rule governs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReminderRecordKind {
    Incident,
    Alert,
    ScheduledMaintenance,
}

/// First matching enabled reminder rule for a record.
#[derive(Debug, Clone)]
pub struct MatchedReminderRule {
    pub id: Uuid,
    pub interval_minutes: i64,
    /// What ends the reminders.
    pub until: RemindedUntil,
    pub remind_while_scheduled: bool,
    pub reminder_target: String,
    pub reminder_message: Option<String>,
}

/// State metadata for order-based stop-state evaluation.
#[derive(Debug, Clone)]
pub struct OrderedStateRow {
    pub id: Uuid,
    pub order: i32,
    pub is_created: bool,
    pub is_acknowledged: bool,
    pub is_resolved: bool,
    pub is_scheduled: bool,
    pub is_ongoing: bool,
    pub is_ended: bool,
}

/// Loads all non-deleted states for `state_table` in ascending `(order, createdAt)` order.
pub async fn load_state_definitions(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Result<Vec<StateDefinition>, DomainError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "name", "order",
                  COALESCE("isCreatedState", FALSE) AS "isCreatedState",
                  COALESCE("isAcknowledgedState", FALSE) AS "isAcknowledgedState",
                  COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(state_table, e))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| pg_failed("state._id", e))?;
        let order: Option<i32> = row
            .try_get::<Option<i16>, _>("order")
            .ok()
            .flatten()
            .map(i32::from)
            .or_else(|| row.try_get::<Option<i32>, _>("order").ok().flatten());
        out.push(StateDefinition {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").unwrap_or_default(),
            order,
            is_created_state: row.try_get("isCreatedState").unwrap_or(false),
            is_acknowledged_state: row.try_get("isAcknowledgedState").unwrap_or(false),
            is_resolved_state: row.try_get("isResolvedState").unwrap_or(false),
        });
    }
    Ok(out)
}

/// Loads all non-deleted states for `state_table` across multiple `project_ids` in one query,
/// grouped by project in ascending `(order, createdAt, _id)` order (#21656).
pub async fn load_state_definitions_for_projects(
    pool: &PgPool,
    state_table: &str,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<StateDefinition>>, DomainError> {
    let mut out: HashMap<Uuid, Vec<StateDefinition>> = HashMap::with_capacity(project_ids.len());
    for &pid in project_ids {
        out.entry(pid).or_default();
    }
    if project_ids.is_empty() {
        return Ok(out);
    }
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId", "name", "order",
                  COALESCE("isCreatedState", FALSE) AS "isCreatedState",
                  COALESCE("isAcknowledgedState", FALSE) AS "isAcknowledgedState",
                  COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY "projectId" ASC, "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(state_table, e))?;

    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| pg_failed("state._id", e))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|e| pg_failed("state.projectId", e))?;
        let order: Option<i32> = row
            .try_get::<Option<i16>, _>("order")
            .ok()
            .flatten()
            .map(i32::from)
            .or_else(|| row.try_get::<Option<i32>, _>("order").ok().flatten());
        out.entry(project_id).or_default().push(StateDefinition {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").unwrap_or_default(),
            order,
            is_created_state: row.try_get("isCreatedState").unwrap_or(false),
            is_acknowledged_state: row.try_get("isAcknowledgedState").unwrap_or(false),
            is_resolved_state: row.try_get("isResolvedState").unwrap_or(false),
        });
    }
    Ok(out)
}

/// Loads scheduled maintenance states in ascending `(order, createdAt)` order.
pub async fn load_maintenance_states(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<OrderedStateRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "order",
                  COALESCE("isScheduledState", FALSE) AS "isScheduledState",
                  COALESCE("isOngoingState", FALSE) AS "isOngoingState",
                  COALESCE("isEndedState", FALSE) AS "isEndedState",
                  COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("ScheduledMaintenanceState", e))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("maint_state._id", e))?;
        let order: i32 = row
            .try_get::<i16, _>("order")
            .map(i32::from)
            .or_else(|_| row.try_get::<i32, _>("order"))
            .unwrap_or(0);
        out.push(OrderedStateRow {
            id,
            order,
            is_created: false,
            is_acknowledged: false,
            is_resolved: row.try_get("isResolvedState").unwrap_or(false),
            is_scheduled: row.try_get("isScheduledState").unwrap_or(false),
            is_ongoing: row.try_get("isOngoingState").unwrap_or(false),
            is_ended: row.try_get("isEndedState").unwrap_or(false),
        });
    }
    Ok(out)
}

/// What a rule for records of `kind` waits for whose `stopRemindersOnState` is `state`: the end of
/// the record, unless it names something before that.
fn reminded_until(kind: ReminderRecordKind, state: Option<&str>) -> RemindedUntil {
    let state = state.unwrap_or_default().trim().to_ascii_lowercase();
    match (kind, state.as_str()) {
        (ReminderRecordKind::Incident | ReminderRecordKind::Alert, "acknowledged") => {
            RemindedUntil::Acknowledged
        }
        (ReminderRecordKind::ScheduledMaintenance, "ongoing") => RemindedUntil::Started,
        (ReminderRecordKind::ScheduledMaintenance, "ended") => RemindedUntil::Ended,
        _ => RemindedUntil::Over,
    }
}

/// Whether a scheduled maintenance event in `current_state_id` has started: it is in Ongoing,
/// Ended, Resolved, or a custom state at or after one of those built-in states (matching
/// `HAS_STARTED` in `status_page_subscribers/reminders.rs`, #21655).
pub async fn has_maintenance_started(
    pool: &PgPool,
    project_id: Uuid,
    current_state_id: Uuid,
) -> Result<bool, DomainError> {
    let states = load_maintenance_states(pool, project_id).await?;
    let Some(current) = states.iter().find(|s| s.id == current_state_id) else {
        return Ok(false);
    };
    if current.is_scheduled {
        return Ok(false);
    }
    if current.is_ongoing || current.is_ended || current.is_resolved {
        return Ok(true);
    }
    let started_order = states
        .iter()
        .filter(|s| s.is_ongoing || s.is_ended || s.is_resolved)
        .map(|s| s.order)
        .min();
    Ok(started_order.is_some_and(|ord| current.order >= ord))
}

/// Whether the reminders of a record in the state `current_state_id` have ended: it is in the
/// state they go on until, or in one after it by `order`.
pub async fn has_reached_reminder_stop_state(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    current_state_id: Uuid,
    until: RemindedUntil,
) -> Result<bool, DomainError> {
    match kind {
        ReminderRecordKind::Incident | ReminderRecordKind::Alert => {
            let state_table = match kind {
                ReminderRecordKind::Incident => "IncidentState",
                ReminderRecordKind::Alert => "AlertState",
                _ => "IncidentState",
            };
            let states = load_state_definitions(pool, state_table, project_id).await?;
            let id_str = current_state_id.to_string();
            if until == RemindedUntil::Acknowledged {
                Ok(is_acknowledged_among(&states, &id_str) || is_resolved_among(&states, &id_str))
            } else {
                Ok(is_resolved_among(&states, &id_str))
            }
        }
        ReminderRecordKind::ScheduledMaintenance => {
            let states = load_maintenance_states(pool, project_id).await?;
            let Some(current) = states.iter().find(|s| s.id == current_state_id) else {
                return Ok(false);
            };
            let threshold_order = match until {
                RemindedUntil::Started => states.iter().find(|s| s.is_ongoing).map(|s| s.order),
                RemindedUntil::Ended => states.iter().find(|s| s.is_ended).map(|s| s.order),
                RemindedUntil::Acknowledged | RemindedUntil::Over => states
                    .iter()
                    .find(|s| s.is_resolved)
                    .or_else(|| states.iter().find(|s| s.is_ended))
                    .map(|s| s.order),
            };
            Ok(match threshold_order {
                Some(ord) => current.order >= ord,
                None => current.is_resolved || current.is_ended,
            })
        }
    }
}

/// Finds the first matching enabled reminder rule (`order ASC, createdAt ASC`) for `record_id`.
pub async fn find_matching_reminder_rule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<MatchedReminderRule>, DomainError> {
    let (rule_table, rule_fk, sev_join, label_join, extra_cols, subject_kind) = match kind {
        ReminderRecordKind::Incident => (
            "IncidentReminderRule",
            "incidentReminderRuleId",
            Some(("IncidentReminderRuleIncidentSeverity", "incidentSeverityId")),
            "IncidentReminderRuleLabel",
            r#"FALSE AS "remindWhileScheduled",
               COALESCE("reminderTarget", 'OwnersAndWorkspaceChannels') AS "reminderTarget",
               "reminderMessage""#,
            RuleRecordKind::Incident,
        ),
        ReminderRecordKind::Alert => (
            "AlertReminderRule",
            "alertReminderRuleId",
            Some(("AlertReminderRuleAlertSeverity", "alertSeverityId")),
            "AlertReminderRuleLabel",
            r#"FALSE AS "remindWhileScheduled",
               'OwnersAndWorkspaceChannels'::text AS "reminderTarget",
               NULL::text AS "reminderMessage""#,
            RuleRecordKind::Alert,
        ),
        ReminderRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenanceReminderRule",
            "scheduledMaintenanceReminderRuleId",
            None,
            "ScheduledMaintenanceReminderRuleLabel",
            r#"COALESCE("remindWhileScheduled", FALSE) AS "remindWhileScheduled",
               'OwnersAndWorkspaceChannels'::text AS "reminderTarget",
               NULL::text AS "reminderMessage""#,
            RuleRecordKind::ScheduledMaintenance,
        ),
    };

    let is_on = ou_db_pg::reminder_rule_is_on_sql("r");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "reminderIntervalInMinutes", "stopRemindersOnState",
                  "criteria", {extra_cols}
           FROM "{rule_table}" r
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND {is_on}
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(rule_table, e))?;
    if rows.is_empty() {
        return Ok(None);
    }

    let Some(subject) = load_rule_subject(pool, subject_kind, project_id, record_id).await? else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("reminder_rule._id", e))?,
        );
    }
    let sevs = match sev_join {
        Some((tbl, col)) => load_rule_join_sets(pool, tbl, rule_fk, col, &rule_ids).await?,
        None => HashMap::new(),
    };
    let labels = load_rule_join_sets(pool, label_join, rule_fk, "labelId", &rule_ids).await?;

    let evaluation = RuleEvaluation::of(rule_table, Some(project_id));
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("reminder_rule.id", e))?;
        let interval: i32 = row.try_get("reminderIntervalInMinutes").unwrap_or(0);
        if interval <= 0 {
            continue;
        }
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&id).cloned().unwrap_or_default(),
            label_ids: labels.get(&id).cloned().unwrap_or_default(),
            ..LegacyRuleFilter::default()
        };
        if evaluation.matches(|| matches_rule(&filter, &subject)) {
            return Ok(Some(MatchedReminderRule {
                id,
                interval_minutes: i64::from(interval),
                until: reminded_until(
                    kind,
                    row.try_get::<Option<&str>, _>("stopRemindersOnState")
                        .ok()
                        .flatten(),
                ),
                remind_while_scheduled: row.try_get("remindWhileScheduled").unwrap_or(false),
                reminder_target: row
                    .try_get::<Option<String>, _>("reminderTarget")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "OwnersAndWorkspaceChannels".to_string()),
                reminder_message: row
                    .try_get::<Option<String>, _>("reminderMessage")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
            }));
        }
    }
    Ok(None)
}

/// Computes and persists `nextReminderNotificationAt` for `record_id` from its project's
/// matching reminder rule and current state. The rule's interval starts at `now`.
pub async fn refresh_reminder_schedule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let record = (project_id, record_id);
    write_next_reminder(pool, kind, record, now, ReminderCause::Rule).await
}

/// Has the reminders of a record follow a change of its state: they stop in a state its rule
/// stops at, and start again once the record is open again. A reminder that is still to come
/// stays when it is: acknowledging a record does not put off the next one. What fails is logged.
pub(crate) async fn stop_or_restart_reminders(
    pool: &PgPool,
    kind: ReminderRecordKind,
    record: (Uuid, Uuid),
) {
    if let Err(err) = try_stop_or_restart_reminders(pool, kind, record).await {
        tracing::error!(
            project_id = %record.0,
            record_id = %record.1,
            kind = ?kind,
            error = %err,
            "Failed to stop or restart the reminders of a record whose state changed"
        );
    }
}

/// As [`stop_or_restart_reminders`], for whoever tries again what fails.
pub(crate) async fn try_stop_or_restart_reminders(
    pool: &PgPool,
    kind: ReminderRecordKind,
    record: (Uuid, Uuid),
) -> Result<(), DomainError> {
    write_next_reminder(pool, kind, record, Utc::now(), ReminderCause::State).await?;
    Ok(())
}

/// Has the next reminder of a maintenance event follow its start, which was `before`: where its
/// rule waits for the start, and the start was or is still ahead. Any other reminder is not
/// counted from it, and stays when it is.
pub(crate) async fn follow_moved_start(
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    before: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let kind = ReminderRecordKind::ScheduledMaintenance;
    let cause = ReminderCause::StartMovedFrom(before);
    write_next_reminder(pool, kind, (project_id, event_id), now, cause).await?;
    Ok(())
}

/// Why the next reminder of a record is worked out again.
#[derive(Debug, Clone, Copy)]
enum ReminderCause {
    /// Something its rule is matched on changed, the rule itself, or whether it reminds at all.
    Rule,
    /// Its state changed: only a reminder that stops or starts again is written.
    State,
    /// Only the start of a maintenance event changed, which was then.
    StartMovedFrom(Option<DateTime<Utc>>),
}

/// Writes when a record is next reminded of, counted from `now`, where `cause` asks for it: the
/// time it worked out. A time that is new starts the workflows that wait for a change of the
/// record, unless it follows from its state, whose change has started them already.
async fn write_next_reminder(
    pool: &PgPool,
    kind: ReminderRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    now: DateTime<Utc>,
    cause: ReminderCause,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let (table_name, state_col, has_starts_at) = match kind {
        ReminderRecordKind::Incident => ("Incident", "currentIncidentStateId", false),
        ReminderRecordKind::Alert => ("Alert", "currentAlertStateId", false),
        ReminderRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            true,
        ),
    };
    let starts_expr = if has_starts_at {
        r#""startsAt""#
    } else {
        r#"NULL::timestamptz AS "startsAt""#
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("enableReminders", TRUE) AS "enableReminders",
                  "{state_col}" AS "stateId",
                  {starts_expr}
           FROM "{table_name}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed(table_name, e))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
    let state_id: Uuid = row
        .try_get("stateId")
        .map_err(|e| pg_failed("refresh_reminder_schedule.stateId", e))?;
    let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt").ok().flatten();
    let is_ahead = |start: Option<DateTime<Utc>>| start.is_some_and(|start| start > now);

    let mut waits_for_start = false;
    let mut started_in_progress = false;
    let next_at = if !enable_reminders {
        None
    } else if let Some(rule) =
        find_matching_reminder_rule(pool, kind, project_id, record_id).await?
    {
        let stopped =
            has_reached_reminder_stop_state(pool, kind, project_id, state_id, rule.until).await?;
        if stopped {
            None
        } else if kind == ReminderRecordKind::ScheduledMaintenance && !rule.remind_while_scheduled {
            let started = has_maintenance_started(pool, project_id, state_id).await?;
            if started {
                started_in_progress = true;
                Some(now + Duration::minutes(rule.interval_minutes))
            } else {
                waits_for_start = true;
                let reference = starts_at.filter(|start| *start > now);
                Some(reference.unwrap_or(now) + Duration::minutes(rule.interval_minutes))
            }
        } else {
            Some(now + Duration::minutes(rule.interval_minutes))
        }
    } else {
        None
    };
    let condition = match cause {
        ReminderCause::Rule => "",
        ReminderCause::State if started_in_progress => {
            // Pull forward a reminder that was parked at future `startsAt + interval` once the
            // event is manually started early (#21655), without pushing back an already-sooner
            // reminder on later post-start state changes.
            r#"AND (("nextReminderNotificationAt" IS NULL) <> ($2::timestamptz IS NULL) OR "nextReminderNotificationAt" > $2)"#
        }
        ReminderCause::State => {
            r#"AND ("nextReminderNotificationAt" IS NULL) <> ($2::timestamptz IS NULL)"#
        }
        ReminderCause::StartMovedFrom(before) => {
            if !waits_for_start || !(is_ahead(before) || is_ahead(starts_at)) {
                return Ok(None);
            }
            ""
        }
    };

    let written = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table_name}"
           SET "nextReminderNotificationAt" = $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND "nextReminderNotificationAt" IS DISTINCT FROM $2 {condition}"#
    )))
    .bind(record_id)
    .bind(next_at)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("refresh_reminder_schedule.update", e))?;
    if written.rows_affected() > 0 && !matches!(cause, ReminderCause::State) {
        let columns = ["nextReminderNotificationAt"];
        announce_update(table_name, &[record_id], &columns).await;
    }

    Ok(next_at)
}

/// Works out when each open record in `project_id` is next reminded of, counted from `now`, once a
/// reminder rule is created, updated, moved or deleted. One that fails holds up no other. Answers
/// how many there are, and fails where one of them is left, for that or for `deadline`.
pub async fn refresh_open_records_for_reminder_rule(
    pool: &PgPool,
    kind: ReminderRecordKind,
    project_id: Uuid,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, DomainError> {
    let (table_name, state_col, open_state_ids) = match kind {
        ReminderRecordKind::Incident | ReminderRecordKind::Alert => {
            let (table_name, state_col, state_table) = match kind {
                ReminderRecordKind::Alert => ("Alert", "currentAlertStateId", "AlertState"),
                _ => ("Incident", "currentIncidentStateId", "IncidentState"),
            };
            let states = load_state_definitions(pool, state_table, project_id).await?;
            let open_state_ids: Vec<Uuid> = states
                .iter()
                .filter(|s| !is_resolved_among(&states, &s.id))
                .filter_map(|s| Uuid::parse_str(&s.id).ok())
                .collect();
            (table_name, state_col, open_state_ids)
        }
        ReminderRecordKind::ScheduledMaintenance => {
            let states = load_maintenance_states(pool, project_id).await?;
            let resolved_ord = states.iter().find(|s| s.is_resolved).map(|s| s.order);
            let open_state_ids = states
                .iter()
                .filter(|s| match resolved_ord {
                    Some(ord) => s.order < ord,
                    None => !s.is_resolved,
                })
                .map(|s| s.id)
                .collect();
            (
                "ScheduledMaintenance",
                "currentScheduledMaintenanceStateId",
                open_state_ids,
            )
        }
    };
    let record_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "{state_col}" = ANY($2)
           ORDER BY "createdAt" DESC
           LIMIT {LIMIT_MAX}"#
    )))
    .bind(project_id)
    .bind(&open_state_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("refresh_open_records", e))?;

    let all = record_ids.len();
    let left: Vec<String> = stream::iter(record_ids)
        .map(|record_id| async move {
            if deadline.has_passed() {
                return Some("no time was left".to_string());
            }
            let worked_out = refresh_reminder_schedule(pool, kind, project_id, record_id, now);
            let error = worked_out.await.err()?;
            Some(format!("{table_name} {record_id}: {error}"))
        })
        .buffer_unordered(WORKED_OUT_AT_ONCE)
        .filter_map(std::future::ready)
        .collect()
        .await;
    match left.first() {
        None => Ok(u64::try_from(all).unwrap_or(u64::MAX)),
        Some(first) => Err(DomainError::Internal(format!(
            "The next reminder of {} of {all} open records of the project {project_id} is still to be worked out: {first}",
            left.len(),
        ))),
    }
}
