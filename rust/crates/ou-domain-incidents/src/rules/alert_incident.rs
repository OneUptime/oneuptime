//! Alert-to-incident rule engine (`AlertIncidentRuleEngineService`).

use super::*;
use crate::grouping::{grouping_keys_of, read_resources, resources_key_part, sorted_ids};
use crate::state::EpisodeKind;
use crate::who_is_told::context::read_severities;
use crate::who_is_told::declarations::declared_incident_severity;
use ou_config::automatic_records::HELD_BACK_FOR;
use ou_db_pg::workspace_messaging::RECORD_FOLLOW_UP_QUEUE;
use ou_db_pg::{find_relation, find_table};
use ou_model_hooks::alert_feed::{AlertFeedEventType, ALERT_FEED};
use ou_model_hooks::entry_words::alert_incident_rule_executed;
use ou_model_hooks::feed::{create_feed_item_once, FeedItem, RED_500};
use ou_model_hooks::service_references::affected_resource_lists;
use ou_model_hooks::DashboardUrl;
use sqlx::postgres::PgRow;

// ============================================================================
// 5. Alert-to-Incident Rule Engine (`AlertIncidentRuleEngineService`)
// ============================================================================

/// How long after a check of an alert that failed it is checked again
/// (`ALERT_INCIDENT_RULE_CHECK_LEASE_IN_MINUTES`).
const MINUTES_TO_THE_NEXT_TRY: i64 = 5;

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

/// What an incident's create carries of the rule that declares it: how many minutes it waited.
pub(crate) const RULE_WAITED_KEY: &str = "alertIncidentRuleWaitedInMinutes";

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
///   or declares a new `Incident` through `service` (full hooks, number, timeline, owners, link),
///   and says so in the alert's feed, with a link into the Dashboard at `dashboard_url`.
/// - While the server opens no incidents by itself (`holds_incidents_back`) none is declared: an
///   alert that no open incident takes in is [`AlertIncidentRuleResult::Waiting`], and checked
///   again after [`HELD_BACK_FOR`].
/// - A check that fails, whatever the reason, is run again [`MINUTES_TO_THE_NEXT_TRY`] minutes later
///   by the job that declares when a rule's wait is up.
pub async fn evaluate_alert_incident_rules(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    holds_incidents_back: bool,
    project_id: Uuid,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    let alert = (project_id, alert_id);
    let result = run_alert_incident_rules(
        pool,
        service,
        dashboard_url,
        holds_incidents_back,
        alert,
        now,
    )
    .await;
    if result.is_err() {
        let next_try = now.max(Utc::now()) + Duration::minutes(MINUTES_TO_THE_NEXT_TRY);
        if let Err(error) = schedule_incident_rule_check(pool, alert_id, next_try).await {
            tracing::error!(
                %alert_id,
                %error,
                "The incident rules of an alert failed and could not be scheduled to run again"
            );
        }
    }
    result
}

async fn run_alert_incident_rules(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    holds_incidents_back: bool,
    (project_id, alert_id): (Uuid, Uuid),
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
            schedule_incident_rule_check(pool, alert_id, declare_at).await?;
            return Ok(AlertIncidentRuleResult::Waiting(declare_at));
        }
    }

    let puts_alerts_together: bool = rule
        .try_get("groupAlertsIntoExistingIncident")
        .unwrap_or(false);
    let group = if puts_alerts_together {
        let secret = service.encryption_secret();
        Some(AlertGroup::read(pool, (rule_id, &rule), &alert, &subject, secret).await)
    } else {
        None
    };

    // Serialize concurrent alerts of the same group (and concurrent evaluations of this alert)
    // across replicas, holding the lock across the PgService incident/link write.
    let group_lock = group
        .as_ref()
        .map(|group| LockName::new("AlertIncidentRuleGrouping", group.lock_key.as_str()));
    let alert_lock = LockName::new("AlertIncidentRuleAlert", alert_id.to_string());
    let locks = RuleLocks::take(group_lock.into_iter().chain([alert_lock])).await;
    let result = join_or_declare(
        pool,
        service,
        &DeclareIncidentContext {
            project_id,
            alert_id,
            rule: &rule,
            rule_id,
            alert: &alert,
            group,
            waited: declare_after_mins,
            holds_incidents_back,
            now,
        },
    )
    .await;
    locks.release().await;
    // One that it declared says so itself as it is made.
    if let Ok(AlertIncidentRuleResult::LinkedToExistingIncident(incident_id)) = &result {
        let alert = (project_id, alert_id);
        let name: String = rule.try_get("name").unwrap_or_default();
        let rule = (name.as_str(), declare_after_mins);
        tell_incident_joined(pool, service, dashboard_url, alert, rule, *incident_id).await;
    }
    result
}

/// Under its locks: adds the alert to the open incident of its group, or else declares one from it,
/// at once or as soon as the server does so again, unless it was put into one meanwhile.
async fn join_or_declare(
    pool: &PgPool,
    service: &PgService,
    ctx: &DeclareIncidentContext<'_>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    // First whether a link is still to come, which is there once it no longer is.
    if is_incident_to_be_linked(pool, ctx.alert_id).await?
        || is_alert_linked_to_incident(
            pool,
            ctx.project_id,
            ctx.alert_id,
            "AlertIncidentRule.recheck_linked",
        )
        .await?
    {
        clear_next_incident_rule_check(pool, ctx.alert_id).await?;
        return Ok(AlertIncidentRuleResult::AlreadyLinked);
    }
    if let Some(group) = &ctx.group {
        if let Some(incident_id) =
            try_link_alert_to_existing_incident(pool, service, ctx, &group.keys).await?
        {
            return Ok(AlertIncidentRuleResult::LinkedToExistingIncident(
                incident_id,
            ));
        }
    }
    if ctx.holds_incidents_back {
        let next = ctx.now.max(Utc::now()) + HELD_BACK_FOR;
        schedule_incident_rule_check(pool, ctx.alert_id, next).await?;
        return Ok(AlertIncidentRuleResult::Waiting(next));
    }
    declare_incident_from_alert_rule(pool, service, ctx).await
}

/// Says in the feed of an alert that a rule linked to an open incident which one that is.
async fn tell_incident_joined(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    (project_id, alert_id): (Uuid, Uuid),
    rule: (&str, i32),
    incident_id: Uuid,
) {
    let number: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("incidentNumberWithPrefix", ''), '#' || "incidentNumber"::text)
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_optional(pool)
    .await;
    let incident = match number {
        Ok(number) => number
            .flatten()
            .map_or("An incident".to_string(), |number| {
                format!("Incident {number}")
            }),
        Err(error) => {
            tracing::error!(
                %alert_id,
                %incident_id,
                error = %error,
                "What an alert incident rule did could not be written in the alert's feed"
            );
            return;
        }
    };
    let link = dashboard_url.add_route(&format!("/{project_id}/incidents/{incident_id}"));
    let (project_id, alert_id) = (project_id.to_string(), alert_id.to_string());
    let alert = (project_id.as_str(), alert_id.as_str());
    tell_rule_executed(service, alert, rule, (&incident, &link), false).await;
}

/// Says in the alert's feed, unless it does already, which rule ran, after waiting how many
/// minutes, and what came of it: the incident it declared, or the open one the alert joined, by
/// its name and its page. An entry that cannot be written is logged: the incident stays.
pub(crate) async fn tell_rule_executed(
    service: &PgService,
    (project_id, alert_id): (&str, &str),
    (rule_name, waited): (&str, i32),
    incident: (&str, &str),
    is_declared: bool,
) {
    let waited = (waited > 0).then(|| wait_in_words(waited));
    let item = FeedItem {
        record_id: alert_id.to_string(),
        project_id: project_id.to_string(),
        event_type: AlertFeedEventType::INCIDENT_RULE_EXECUTED
            .as_str()
            .to_string(),
        feed_info_in_markdown: alert_incident_rule_executed(
            rule_name,
            incident,
            is_declared,
            waited.as_deref(),
        ),
        display_color: Some(RED_500.to_string()),
        ..FeedItem::default()
    };
    create_feed_item_once(service, ALERT_FEED, item).await;
}

/// A rule's wait as a person says it (`formatAlertIncidentRuleWait`): "1 minute", "1 hour 30
/// minutes", "2 days".
fn wait_in_words(minutes: i32) -> String {
    [
        ("day", minutes / (24 * 60)),
        ("hour", minutes % (24 * 60) / 60),
        ("minute", minutes % 60),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .map(|(unit, count)| format!("{count} {unit}{}", if count == 1 { "" } else { "s" }))
    .collect::<Vec<_>>()
    .join(" ")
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

    let evaluation = RuleEvaluation::of("AlertIncidentRule", Some(subject.project_id));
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
        if evaluation.matches(|| matches_rule(&filter, &subject)) {
            return Ok(Some((subject, row)));
        }
    }

    clear_next_incident_rule_check(pool, alert_id).await?;
    Ok(None)
}

/// The alerts that go into one incident together, for a rule that puts them there.
struct AlertGroup {
    /// The key a new incident of the group is stored with.
    stored_key: String,
    /// The keys an open one may be stored with.
    keys: Vec<String>,
    /// What the group's lock is called.
    lock_key: String,
}

impl AlertGroup {
    async fn read(
        pool: &PgPool,
        (rule_id, rule): (Uuid, &PgRow),
        alert: &AlertRuleSnapshot,
        subject: &RuleSubject,
        secret: &str,
    ) -> Self {
        let project_id = subject.project_id;
        let resource = if is_on(rule, "groupByAffectedResource") {
            let resources = read_resources(pool, EpisodeKind::Alert, subject).await;
            let groups_by_monitor = is_on(rule, "groupByMonitor");
            Some(resources_key_part(
                &resources,
                alert.monitor_id,
                groups_by_monitor,
            ))
        } else {
            None
        };
        // An earlier version of this server grouped by the first resource of five kinds that an
        // alert is linked to itself. All those without one were a group too, which they are not.
        let former_resource = first_affected_resource_part(subject);
        let has_former_key = resource.is_none() || former_resource.is_some();
        let former = has_former_key.then(|| {
            let former_resource = former_resource.filter(|_| resource.is_some());
            let all = format!("rule:{rule_id}");
            grouping_key(rule, alert, subject, former_resource, &all)
        });
        let key = grouping_key(rule, alert, subject, resource, "default");
        let (stored_key, keys) = grouping_keys_of(
            &key,
            former.as_slice(),
            secret,
            project_id,
            &alert.title,
            alert.is_private,
        );
        Self {
            stored_key,
            keys,
            lock_key: format!("{project_id}-{rule_id}-{key}"),
        }
    }
}

/// Whether the switch `column` of a rule is on.
fn is_on(rule: &PgRow, column: &str) -> bool {
    rule.try_get(column).unwrap_or(false)
}

/// The key of the group an alert is in (`buildGroupingKey`). `resource` stands for what the alert
/// is on, for a rule that groups by it, and `all` for every alert of a rule that groups by nothing.
fn grouping_key(
    rule: &PgRow,
    alert: &AlertRuleSnapshot,
    subject: &RuleSubject,
    resource: Option<String>,
    all: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(monitor) = alert.monitor_id.filter(|_| is_on(rule, "groupByMonitor")) {
        parts.push(format!("monitor:{monitor}"));
    }
    parts.extend(resource);
    if let Some(severity) = alert
        .alert_severity_id
        .filter(|_| is_on(rule, "groupBySeverity"))
    {
        parts.push(format!("severity:{severity}"));
    }
    if is_on(rule, "groupByAlertTitle") && !alert.title.is_empty() {
        parts.push(EpisodeGroupingKey::get_title_part(&alert.title));
    }
    if is_on(rule, "groupByAlertLabels") {
        parts.push(format!("alertLabels:{}", sorted_ids(&subject.label_ids)));
    }
    if is_on(rule, "groupByMonitorLabels") && alert.monitor_id.is_some() {
        let labels = subject.monitors.iter().flat_map(|m| m.label_ids.iter());
        parts.push(format!("monitorLabels:{}", sorted_ids(labels)));
    }
    if parts.is_empty() {
        all.to_string()
    } else {
        parts.join("|")
    }
}

/// Adds the alert to the open incident of its group whose last alert is the latest, a private alert
/// to a private one and any other to one that is not (`findMatchingOpenIncident`). `keys` are those
/// the incident may be stored with.
async fn try_link_alert_to_existing_incident(
    pool: &PgPool,
    service: &PgService,
    ctx: &DeclareIncidentContext<'_>,
    keys: &[String],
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
             AND COALESCE("isPrivate", FALSE) = $6
             AND "deletedAt" IS NULL
             AND ($5::timestamptz IS NULL OR COALESCE("lastAlertLinkedAt", "createdAt") >= $5)
           ORDER BY COALESCE("lastAlertLinkedAt", "createdAt") DESC
           LIMIT 1"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.rule_id)
    .bind(keys)
    .bind(&unresolved_inc_state_ids)
    .bind(cutoff)
    .bind(ctx.alert.is_private)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("AlertIncidentRule.find_existing_incident", e))?;

    let Some(existing_inc_id) = existing_inc else {
        return Ok(None);
    };

    if let Some(link_table) = find_table("IncidentAlert") {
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
    /// The alerts it is put together with, for a rule that does.
    group: Option<AlertGroup>,
    /// How many minutes the rule waited.
    waited: i32,
    /// Whether the server opens no incidents by itself.
    holds_incidents_back: bool,
    now: DateTime<Utc>,
}

async fn declare_incident_from_alert_rule(
    pool: &PgPool,
    service: &PgService,
    ctx: &DeclareIncidentContext<'_>,
) -> Result<AlertIncidentRuleResult, DomainError> {
    let rule_name: String = ctx.rule.try_get("name").unwrap_or_default();
    let show_on_status: bool = ctx.rule.try_get("showIncidentOnStatusPage").unwrap_or(true);

    let Some(inc_severity_id) = severity_of_declared(pool, ctx).await? else {
        return Err(DomainError::BadData(
            "The project has no incident severity to declare an incident with.".to_string(),
        ));
    };
    let (Some(alert_table), Some(inc_table)) = (find_table("Alert"), find_table("Incident")) else {
        return Err(DomainError::Internal(
            "Alert or Incident table not found in metadata.".to_string(),
        ));
    };

    // What the incident takes over from the alert: its labels, and every list of resources and
    // objectives that both have (`getAlertIncidentRuleResourceColumns`).
    let lists = affected_resource_lists()
        .chain(["serviceLevelObjectives"])
        .filter(|list| {
            find_relation(alert_table, list).is_some() && find_relation(inc_table, list).is_some()
        });
    let mut select: Map<String, Value> = lists
        .map(|list| (list.to_string(), json!({ "_id": true })))
        .collect();
    let labels = json!({ "_id": true, "isArchived": true });
    select.insert("labels".to_string(), labels);
    select.insert("_id".to_string(), json!(true));
    let Some(taken_over) = service
        .find_one_by_id(
            alert_table,
            ctx.alert_id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await?
    else {
        return Ok(AlertIncidentRuleResult::NoRuleMatched);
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
    if let Some(group) = &ctx.group {
        data.insert(
            "alertIncidentGroupingKey".to_string(),
            json!(group.stored_key),
        );
    }
    data.insert("lastAlertLinkedAt".to_string(), json!(ctx.now.to_rfc3339()));
    if let Some(mid) = ctx.alert.monitor_id {
        data.insert("monitors".to_string(), json!([{"_id": mid.to_string()}]));
    }
    for (list, records) in taken_over {
        let is_archived = |record: &Value| record.get("isArchived") == Some(&json!(true));
        let records: Vec<Value> = records
            .as_array()
            .into_iter()
            .flatten()
            .filter(|record| !is_archived(record))
            .filter_map(|record| Some(json!({ "_id": record.get("_id")? })))
            .collect();
        if !records.is_empty() {
            data.insert(list, Value::Array(records));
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
    // Named in the incident's "Declared from 1 alert" entry, and so in its channels, and in the
    // alert's feed, which says how long the rule waited too.
    create_by.misc_data_props.insert(
        crate::hooks::DECLARED_BY_ALERT_INCIDENT_RULE_KEY.to_string(),
        json!(rule_name.as_str()),
    );
    create_by
        .misc_data_props
        .insert(RULE_WAITED_KEY.to_string(), json!(ctx.waited));

    let created = service.create_with(inc_table, create_by).await?;
    clear_next_incident_rule_check(pool, ctx.alert_id).await?;

    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| DomainError::Internal("Declared incident missing _id".to_string()))?;
    Ok(AlertIncidentRuleResult::DeclaredIncident(created_id))
}

/// The part an earlier version of this server put in a key for the resources of an alert.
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

/// The severity of the incident declared from the alert (`getIncidentSeverityId`). None for a
/// project that has none to give it.
async fn severity_of_declared(
    pool: &PgPool,
    ctx: &DeclareIncidentContext<'_>,
) -> Result<Option<Uuid>, DomainError> {
    let named: Option<Uuid> = ctx.rule.try_get("incidentSeverityId").ok().flatten();
    let named = named.map(|id| id.to_string());
    let of_alert = ctx.alert.alert_severity_id.map(|id| id.to_string());
    let severity = declared_incident_severity(
        named.as_deref(),
        &of_alert.unwrap_or_default(),
        &read_severities(pool, "IncidentSeverity", ctx.project_id).await?,
        &read_severities(pool, "AlertSeverity", ctx.project_id).await?,
    );
    Ok(severity.and_then(|id| Uuid::parse_str(&id).ok()))
}

/// Has the alert checked at `at` (`scheduleCheck`): the job that declares when a rule's wait is up
/// finds it by this.
async fn schedule_incident_rule_check(
    pool: &PgPool,
    alert_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    sqlx::query(
        r#"UPDATE "Alert"
           SET "nextIncidentRuleCheckAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(at)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("Alert.schedule_incident_rule_check", e))?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::wait_in_words;

    #[test]
    fn a_wait_is_said_in_its_largest_units() {
        let said = [1, 15, 60, 90, 1_440, 1_501, 10_080].map(wait_in_words);
        assert_eq!(
            said,
            [
                "1 minute",
                "15 minutes",
                "1 hour",
                "1 hour 30 minutes",
                "1 day",
                "1 day 1 hour 1 minute",
                "7 days",
            ]
        );
    }
}
