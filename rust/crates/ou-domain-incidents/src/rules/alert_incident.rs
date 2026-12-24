//! Alert-to-incident rule engine (`AlertIncidentRuleEngineService`).

use super::*;
use ou_db_pg::workspace_messaging::RECORD_FOLLOW_UP_QUEUE;
use sqlx::postgres::PgRow;

// ============================================================================
// 5. Alert-to-Incident Rule Engine (`AlertIncidentRuleEngineService`)
// ============================================================================

/// Outcome of evaluating `AlertIncidentRule` rows for an alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertIncidentRuleResult {
    NoRuleMatched,
    AlreadyLinked,
    Resolved,
    Waiting(DateTime<Utc>),
    LinkedToExistingIncident(Uuid),
    DeclaredIncident(Uuid),
}

struct AlertRuleSnapshot {
    title: String,
    description: Option<String>,
    is_private: bool,
    monitor_id: Option<Uuid>,
    alert_severity_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

/// Evaluates `AlertIncidentRule` rows for `alert_id` in ascending `(order, createdAt)` order.
///
/// - If the alert is already linked or resolved, clears `nextIncidentRuleCheckAt`.
/// - If the first matching rule has `declareAfterInMinutes > 0` and wait has not elapsed,
///   schedules `Alert.nextIncidentRuleCheckAt` and returns [`AlertIncidentRuleResult::Waiting`].
/// - Otherwise either groups into an existing open incident (when `groupAlertsIntoExistingIncident`)
///   or declares a new `Incident` through `service` (full hooks, number, timeline, owners, link).
pub async fn evaluate_alert_incident_rules(
    pool: &PgPool,
    service: &PgService,
    encryption_secret: &str,
    project_id: Uuid,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    // 1. Skip if already linked to any incident.
    if is_alert_linked_to_incident(
        pool,
        project_id,
        alert_id,
        "AlertIncidentRule.already_linked",
    )
    .await?
    {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::AlreadyLinked);
    }

    // 2. Load alert basics and verify not resolved (by state order!).
    let Some(alert) = load_unresolved_alert_snapshot(pool, project_id, alert_id).await? else {
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };
    let Some(alert) = alert else {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(AlertIncidentRuleResult::Resolved);
    };

    // 3. Load enabled AlertIncidentRule rows in priority order and find the first match.
    let Some((subject, rule)) =
        find_matching_alert_incident_rule(pool, project_id, alert_id).await?
    else {
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    let rule_id: Uuid = rule
        .try_get("_id")
        .map_err(|e| pg_failed("AlertIncidentRule.matched._id", e))?;
    let declare_after_mins: i32 = rule.try_get("declareAfterInMinutes").unwrap_or(0).max(0);

    if declare_after_mins > 0 {
        let declare_at = alert.created_at + Duration::minutes(i64::from(declare_after_mins));
        if now < declare_at {
            sqlx::query(
                r#"UPDATE "Alert"
                   SET "nextIncidentRuleCheckAt" = $2,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .bind(declare_at)
            .execute(pool)
            .await
            .map_err(|e| pg_failed("AlertIncidentRule.schedule_wait", e))?;
            return Ok(AlertIncidentRuleResult::Waiting(declare_at));
        }
    }

    let group_into_existing: bool = rule
        .try_get("groupAlertsIntoExistingIncident")
        .unwrap_or(false);
    let effective_secret = if encryption_secret.is_empty() {
        service.encryption_secret()
    } else {
        encryption_secret
    };

    // Build alert-incident grouping key if grouping is enabled on this rule.
    let (store_key, match_keys, lock_key) = if group_into_existing {
        build_alert_incident_grouping_keys(
            &rule,
            rule_id,
            project_id,
            &alert,
            &subject,
            effective_secret,
        )
    } else {
        (None, Vec::new(), None)
    };

    // Serialize concurrent alerts matching the same grouping key (and concurrent evaluations of
    // this alert) across replicas, holding the lock across the PgService incident/link write.
    let group = lock_key.map(|key| LockName::new("AlertIncidentRuleGrouping", key));
    let alert_lock = LockName::new("AlertIncidentRuleAlert", alert_id.to_string());
    let locks = RuleLocks::take(group.into_iter().chain([alert_lock])).await;

    // Re-check link status under lock: first whether a link is still to come, which is there once
    // it no longer is.
    if is_incident_to_be_linked(pool, alert_id).await?
        || is_alert_linked_to_incident(
            pool,
            project_id,
            alert_id,
            "AlertIncidentRule.recheck_linked",
        )
        .await?
    {
        clear_next_incident_rule_check(pool, alert_id).await?;
        locks.release().await;
        return Ok(AlertIncidentRuleResult::AlreadyLinked);
    }

    // Try linking to an existing open incident created by this rule when grouping is enabled.
    if group_into_existing && !match_keys.is_empty() {
        if let Some(existing_inc_id) = try_link_alert_to_existing_incident(
            pool,
            service,
            &ExistingIncidentLookup {
                project_id,
                alert_id,
                rule: &rule,
                rule_id,
                match_keys: &match_keys,
                now,
            },
        )
        .await?
        {
            locks.release().await;
            return Ok(AlertIncidentRuleResult::LinkedToExistingIncident(
                existing_inc_id,
            ));
        }
    }

    let result = declare_incident_from_alert_rule(
        pool,
        service,
        &DeclareIncidentContext {
            project_id,
            alert_id,
            rule: &rule,
            rule_id,
            alert: &alert,
            subject: &subject,
            store_key,
            now,
        },
    )
    .await;
    locks.release().await;
    result
}

async fn is_alert_linked_to_incident(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    label: &'static str,
) -> Result<bool, DomainError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "IncidentAlert"
               WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_one(pool)
    .await
    .map_err(|e| pg_failed(label, e))
}

/// Whether an incident is declared from the alert whose create has not linked it yet: the server
/// that declared it stopped there, and the incident's follow-up job goes on with it.
async fn is_incident_to_be_linked(pool: &PgPool, alert_id: Uuid) -> Result<bool, DomainError> {
    let failed = |e| pg_failed("AlertIncidentRule.incident_to_be_linked", e);
    // A database without the jobs' table, which only a unit test has, has no job.
    let has_jobs: bool = sqlx::query_scalar(r#"SELECT to_regclass('ou_jobs') IS NOT NULL"#)
        .fetch_one(pool)
        .await
        .map_err(failed)?;
    if !has_jobs {
        return Ok(false);
    }
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" IN ('queued', 'running')
                 AND "payload" #> '{data,create,handedOn,alertIdsToLink}' @> to_jsonb($2::text)
           )"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(alert_id.to_string())
    .fetch_one(pool)
    .await
    .map_err(failed)
}

/// Returns `Ok(None)` when the alert does not exist, `Ok(Some(None))` when already resolved,
/// and `Ok(Some(Some(snapshot)))` when open and eligible for rule evaluation.
async fn load_unresolved_alert_snapshot(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<Option<AlertRuleSnapshot>>, DomainError> {
    let alert_row = sqlx::query(
        r#"SELECT "title", "description", "monitorId", "alertSeverityId",
                  "currentAlertStateId", COALESCE("isPrivate", FALSE) AS "isPrivate",
                  "createdAt", "alertNumber", "alertNumberWithPrefix"
           FROM "Alert"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.load_alert", e))?;
    let Some(alert_row) = alert_row else {
        return Ok(None);
    };

    let current_state_id: Uuid = alert_row
        .try_get("currentAlertStateId")
        .map_err(|e| pg_failed("AlertIncidentRule.currentAlertStateId", e))?;
    let alert_states = load_state_definitions(pool, "AlertState", project_id).await?;
    if is_resolved_among(&alert_states, &current_state_id.to_string()) {
        return Ok(Some(None));
    }

    let created_at: DateTime<Utc> = alert_row
        .try_get("createdAt")
        .map_err(|e| pg_failed("AlertIncidentRule.createdAt", e))?;
    let title: String = alert_row
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Alert".to_string());
    Ok(Some(Some(AlertRuleSnapshot {
        title,
        description: alert_row.try_get("description").ok().flatten(),
        is_private: alert_row.try_get("isPrivate").unwrap_or(false),
        monitor_id: alert_row.try_get("monitorId").ok().flatten(),
        alert_severity_id: alert_row.try_get("alertSeverityId").ok().flatten(),
        created_at,
    })))
}

async fn find_matching_alert_incident_rule(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<(RuleSubject, PgRow)>, DomainError> {
    let rules = sqlx::query(
        r#"SELECT "_id", "name", "criteria",
                  "alertTitlePattern", "alertDescriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern",
                  "incidentSeverityId",
                  COALESCE("declareAfterInMinutes", 0) AS "declareAfterInMinutes",
                  COALESCE("showIncidentOnStatusPage", TRUE) AS "showIncidentOnStatusPage",
                  COALESCE("groupAlertsIntoExistingIncident", FALSE) AS "groupAlertsIntoExistingIncident",
                  COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                  COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                  COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                  COALESCE("groupByAlertTitle", FALSE) AS "groupByAlertTitle",
                  COALESCE("groupByAlertLabels", FALSE) AS "groupByAlertLabels",
                  COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                  COALESCE("enableGroupingTimeWindow", TRUE) AS "enableGroupingTimeWindow",
                  "groupingTimeWindowMinutes"
           FROM "AlertIncidentRule"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.list", e))?;

    if rules.is_empty() {
        clear_next_incident_rule_check(pool, alert_id).await?;
        return Ok(None);
    }

    let Some(subject) =
        load_rule_subject(pool, RuleRecordKind::Alert, project_id, alert_id).await?
    else {
        return Ok(None);
    };

    let mut rule_ids = Vec::with_capacity(rules.len());
    for row in &rules {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("AlertIncidentRule._id", e))?,
        );
    }
    let sevs = load_rule_join_sets(
        pool,
        "AlertIncidentRuleAlertSeverity",
        "alertIncidentRuleId",
        "alertSeverityId",
        &rule_ids,
    )
    .await?;
    let labels = load_rule_join_sets(
        pool,
        "AlertIncidentRuleAlertLabel",
        "alertIncidentRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons = load_rule_join_sets(
        pool,
        "AlertIncidentRuleMonitor",
        "alertIncidentRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels = load_rule_join_sets(
        pool,
        "AlertIncidentRuleMonitorLabel",
        "alertIncidentRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    for row in rules {
        let rid: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("AlertIncidentRule.rid", e))?;
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs.get(&rid).cloned().unwrap_or_default(),
            label_ids: labels.get(&rid).cloned().unwrap_or_default(),
            monitor_ids: mons.get(&rid).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels.get(&rid).cloned().unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("alertTitlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("alertDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if matches_rule(&filter, &subject) {
            return Ok(Some((subject, row)));
        }
    }

    clear_next_incident_rule_check(pool, alert_id).await?;
    Ok(None)
}

fn build_alert_incident_grouping_keys(
    rule: &PgRow,
    rule_id: Uuid,
    project_id: Uuid,
    alert: &AlertRuleSnapshot,
    subject: &RuleSubject,
    effective_secret: &str,
) -> (Option<String>, Vec<String>, Option<String>) {
    let mut parts: Vec<String> = Vec::new();
    if rule.try_get::<bool, _>("groupByMonitor").unwrap_or(false) {
        if let Some(mid) = alert.monitor_id {
            parts.push(format!("monitor:{}", mid.to_string().to_lowercase()));
        }
    }
    if rule
        .try_get::<bool, _>("groupByAffectedResource")
        .unwrap_or(false)
    {
        if let Some(res_part) = first_affected_resource_part(subject) {
            parts.push(res_part);
        }
    }
    if rule.try_get::<bool, _>("groupBySeverity").unwrap_or(false) {
        if let Some(sev) = alert.alert_severity_id {
            parts.push(format!("severity:{}", sev.to_string().to_lowercase()));
        }
    }
    if rule
        .try_get::<bool, _>("groupByAlertTitle")
        .unwrap_or(false)
    {
        parts.push(EpisodeGroupingKey::get_title_part(&alert.title));
    }
    if rule
        .try_get::<bool, _>("groupByAlertLabels")
        .unwrap_or(false)
    {
        let mut l: Vec<String> = subject
            .label_ids
            .iter()
            .map(|u| u.to_string().to_lowercase())
            .collect();
        l.sort();
        if !l.is_empty() {
            parts.push(format!("alertLabels:{}", l.join(",")));
        }
    }
    if rule
        .try_get::<bool, _>("groupByMonitorLabels")
        .unwrap_or(false)
    {
        let mut ml: Vec<String> = subject
            .monitors
            .iter()
            .flat_map(|m| m.label_ids.iter().map(|u| u.to_string().to_lowercase()))
            .collect();
        ml.sort();
        ml.dedup();
        if !ml.is_empty() {
            parts.push(format!("monitorLabels:{}", ml.join(",")));
        }
    }
    let raw_key = if parts.is_empty() {
        format!("rule:{}", rule_id.to_string().to_lowercase())
    } else {
        parts.join("|")
    };
    let (sk, mks) = EpisodeGroupingKey::keys_for_record(
        &raw_key,
        effective_secret,
        &project_id.to_string().to_lowercase(),
        &alert.title,
        alert.is_private,
    );
    (
        Some(sk),
        mks,
        Some(format!("{project_id}-{rule_id}-{raw_key}")),
    )
}

struct ExistingIncidentLookup<'a> {
    project_id: Uuid,
    alert_id: Uuid,
    rule: &'a PgRow,
    rule_id: Uuid,
    match_keys: &'a [String],
    now: DateTime<Utc>,
}

async fn try_link_alert_to_existing_incident(
    pool: &PgPool,
    service: &PgService,
    ctx: &ExistingIncidentLookup<'_>,
) -> Result<Option<Uuid>, DomainError> {
    let enable_window: bool = ctx.rule.try_get("enableGroupingTimeWindow").unwrap_or(true);
    let window_mins: i64 = i64::from(
        ctx.rule
            .try_get::<Option<i32>, _>("groupingTimeWindowMinutes")
            .ok()
            .flatten()
            .filter(|&m| m > 0)
            .unwrap_or(DEFAULT_ALERT_INCIDENT_GROUPING_WINDOW_MINUTES as i32),
    );
    let cutoff = enable_window.then(|| ctx.now - Duration::minutes(window_mins));
    let inc_states = load_state_definitions(pool, "IncidentState", ctx.project_id).await?;
    let unresolved_inc_state_ids: Vec<Uuid> = inc_states
        .iter()
        .filter(|s| !is_resolved_among(&inc_states, &s.id))
        .filter_map(|s| Uuid::parse_str(&s.id).ok())
        .collect();

    if unresolved_inc_state_ids.is_empty() {
        return Ok(None);
    }

    let existing_inc: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "Incident"
           WHERE "projectId" = $1
             AND "alertIncidentRuleId" = $2
             AND "alertIncidentGroupingKey" = ANY($3)
             AND "currentIncidentStateId" = ANY($4)
             AND "deletedAt" IS NULL
             AND ($5::timestamptz IS NULL OR COALESCE("lastAlertLinkedAt", "createdAt") >= $5)
           ORDER BY COALESCE("lastAlertLinkedAt", "createdAt") DESC
           LIMIT 1"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.rule_id)
    .bind(ctx.match_keys)
    .bind(&unresolved_inc_state_ids)
    .bind(cutoff)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.find_existing_incident", e))?;

    let Some(existing_inc_id) = existing_inc else {
        return Ok(None);
    };

    if let Some(link_table) = ou_db_pg::metadata::find_table("IncidentAlert") {
        let mut link = Map::new();
        link.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        link.insert("incidentId".to_string(), json!(existing_inc_id.to_string()));
        link.insert("alertId".to_string(), json!(ctx.alert_id.to_string()));
        service
            .create_with(link_table, CreateBy::new(link, InteractionProps::root()))
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
    }
    sqlx::query(
        r#"UPDATE "Incident"
           SET "lastAlertLinkedAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(existing_inc_id)
    .bind(ctx.now)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.bump_last_alert_linked", e))?;
    clear_next_incident_rule_check(pool, ctx.alert_id).await?;
    Ok(Some(existing_inc_id))
}

struct DeclareIncidentContext<'a> {
    project_id: Uuid,
    alert_id: Uuid,
    rule: &'a PgRow,
    rule_id: Uuid,
    alert: &'a AlertRuleSnapshot,
    subject: &'a RuleSubject,
    store_key: Option<String>,
    now: DateTime<Utc>,
}

async fn declare_incident_from_alert_rule(
    pool: &PgPool,
    service: &PgService,
    ctx: &DeclareIncidentContext<'_>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    let rule_name: String = ctx.rule.try_get("name").unwrap_or_default();
    let show_on_status: bool = ctx.rule.try_get("showIncidentOnStatusPage").unwrap_or(true);

    // Resolve target incident severity: rule's severity -> matched order -> first project severity.
    let rule_sev: Option<Uuid> = ctx.rule.try_get("incidentSeverityId").ok().flatten();
    let target_sev = match rule_sev {
        Some(s) => Some(s),
        None => {
            resolve_fallback_incident_severity(pool, ctx.project_id, ctx.alert.alert_severity_id)
                .await?
        }
    };
    let Some(inc_severity_id) = target_sev else {
        clear_next_incident_rule_check(pool, ctx.alert_id).await?;
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
    };

    // Collect non-archived alert labels to copy onto the declared incident.
    let label_ids_vec: Vec<Uuid> = ctx.subject.label_ids.iter().copied().collect();
    let active_labels: Vec<Uuid> = if label_ids_vec.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "Label"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE"#,
        )
        .bind(ctx.project_id)
        .bind(&label_ids_vec)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("AlertIncidentRule.labels", e))?
    };

    let Some(inc_table) = ou_db_pg::metadata::find_table("Incident") else {
        return Err(DomainError::Internal(
            "Incident table not found in metadata.".to_string(),
        ));
    };

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    data.insert("title".to_string(), json!(ctx.alert.title));
    if let Some(desc) = ctx.alert.description.as_ref().filter(|d| !d.is_empty()) {
        data.insert("description".to_string(), json!(desc));
    }
    data.insert(
        "incidentSeverityId".to_string(),
        json!(inc_severity_id.to_string()),
    );
    data.insert("isPrivate".to_string(), json!(ctx.alert.is_private));
    data.insert(
        "isVisibleOnStatusPage".to_string(),
        json!(!ctx.alert.is_private && show_on_status),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
        json!(!ctx.alert.is_private && show_on_status),
    );
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    data.insert("declaredAt".to_string(), json!(ctx.now.to_rfc3339()));
    data.insert(
        "alertIncidentRuleId".to_string(),
        json!(ctx.rule_id.to_string()),
    );
    if let Some(ref sk) = ctx.store_key {
        data.insert("alertIncidentGroupingKey".to_string(), json!(sk));
    }
    data.insert("lastAlertLinkedAt".to_string(), json!(ctx.now.to_rfc3339()));
    data.insert(
        "rootCause".to_string(),
        json!(format!(
            "Incident automatically declared by alert incident rule \"{rule_name}\"."
        )),
    );
    if let Some(mid) = ctx.alert.monitor_id {
        data.insert("monitors".to_string(), json!([{"_id": mid.to_string()}]));
    }
    if !active_labels.is_empty() {
        data.insert(
            "labels".to_string(),
            Value::Array(
                active_labels
                    .iter()
                    .map(|id| json!({"_id": id.to_string()}))
                    .collect(),
            ),
        );
    }
    for (col, ids) in [
        ("hosts", &ctx.subject.host_ids),
        ("kubernetesClusters", &ctx.subject.k8s_cluster_ids),
        ("dockerHosts", &ctx.subject.docker_host_ids),
        ("podmanHosts", &ctx.subject.podman_host_ids),
        ("services", &ctx.subject.service_ids),
    ] {
        if !ids.is_empty() {
            data.insert(
                col.to_string(),
                Value::Array(
                    ids.iter()
                        .map(|id| json!({"_id": id.to_string()}))
                        .collect(),
                ),
            );
        }
    }

    let mut create_by = CreateBy::new(data, InteractionProps::root());
    create_by.misc_data_props.insert(
        "alertIdsToLink".to_string(),
        json!([ctx.alert_id.to_string()]),
    );
    create_by
        .misc_data_props
        .insert("carryOverAlertOwners".to_string(), json!(true));
    // Named in the incident's "Declared from 1 alert" entry, and so in its channels.
    create_by.misc_data_props.insert(
        crate::hooks::DECLARED_BY_ALERT_INCIDENT_RULE_KEY.to_string(),
        json!(rule_name.as_str()),
    );

    let created = service
        .create_with(inc_table, create_by)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    clear_next_incident_rule_check(pool, ctx.alert_id).await?;

    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| DomainError::Internal("Declared incident missing _id".to_string()))?;
    Ok(AlertIncidentRuleResult::DeclaredIncident(created_id))
}

fn first_affected_resource_part(subject: &RuleSubject) -> Option<String> {
    if let Some(id) = subject.host_ids.first() {
        return Some(format!("host:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.k8s_cluster_ids.first() {
        return Some(format!("k8s:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.docker_host_ids.first() {
        return Some(format!("docker:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.podman_host_ids.first() {
        return Some(format!("podman:{}", id.to_string().to_lowercase()));
    }
    if let Some(id) = subject.service_ids.first() {
        return Some(format!("service:{}", id.to_string().to_lowercase()));
    }
    None
}

async fn resolve_fallback_incident_severity(
    pool: &PgPool,
    project_id: Uuid,
    alert_severity_id: Option<Uuid>,
) -> Result<Option<Uuid>, DomainError> {
    let inc_sevs: Vec<(Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT "_id", "name", COALESCE("order", 1)
           FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("IncidentSeverity.fallback", e))?;

    if inc_sevs.is_empty() {
        return Ok(None);
    }
    if let Some(asev_id) = alert_severity_id {
        let asev: Option<(String, i32)> = sqlx::query_as(
            r#"SELECT "name", COALESCE("order", 1)
               FROM "AlertSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(asev_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| pg_failed("AlertSeverity.lookup", e))?;
        if let Some((aname, aorder)) = asev {
            if let Some((id, _, _)) = inc_sevs
                .iter()
                .find(|(_, name, _)| name.eq_ignore_ascii_case(&aname))
            {
                return Ok(Some(*id));
            }
            if let Some((id, _, _)) = inc_sevs.iter().find(|(_, _, ord)| *ord == aorder) {
                return Ok(Some(*id));
            }
        }
    }
    Ok(inc_sevs.first().map(|(id, _, _)| *id))
}

async fn clear_next_incident_rule_check(pool: &PgPool, alert_id: Uuid) -> Result<(), DomainError> {
    sqlx::query(
        r#"UPDATE "Alert"
           SET "nextIncidentRuleCheckAt" = NULL, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "nextIncidentRuleCheckAt" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("Alert.clear_next_incident_rule_check", e))?;
    Ok(())
}
