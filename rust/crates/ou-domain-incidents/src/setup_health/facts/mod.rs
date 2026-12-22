//! What Setup Health reads of a project to work its findings out
//! (`SetupHealthService.readFacts`): each read as Node makes it, the reads Node lets fail
//! (`attempt`) logged and left at what Node leaves them at, the others failing the answer.

pub(super) use super::model::{
    parse_moment, BalanceFact, CertificateEndingReason, CollectorResourceFact, ConnectionFact,
    Dismissal, DomainCertificateFact, DomainCertificateNoticeFact, DomainFact, DomainParent, Facts,
    FleetFacts, IngestionKeyFact, MonitorFact, MonitorWatch, OwnersFact, PolicyFact, ProbeFact,
    ProjectSenderFact, RecordKind, ResponderFact, ResponderReason, RunnerFact, ScheduleFact,
    StatusPageFact, TwilioFailing, WorkspaceFact, WorkspaceRuleFact, HOST_COLLECTOR_PINNED_VERSION,
    SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
};
pub(super) use super::schedule::{
    expansion_window, is_after, is_before, schedule_reason_over_week, ScheduleInputs,
};
pub(super) use super::SetupHealthSettings;
pub(super) use crate::readiness::{
    self, PersonReadiness, ReadinessSummary, Status as ReadinessStatus,
};
pub(super) use crate::schedule_math::UserOverrideRecord;
pub(super) use crate::state::{DomainError, IncidentsDomainState};
pub(super) use crate::who_is_told::context::ServerSettings;
pub(super) use crate::who_is_told::resolve::{read_chain_monitors, resolve_project, ProjectChains};
pub(super) use chrono::{DateTime, Duration, Utc};
pub(super) use hmac::{Hmac, Mac};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_pg::server_products::ProductKey;
pub(super) use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
pub(super) use ou_notifications::email_settings::{
    read_server_email_environment, ServerEmailEnvironmentReading, ServerEmailSettings,
    SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
pub(super) use serde_json::Value;
pub(super) use sha2::Sha256;
pub(super) use sqlx::postgres::PgRow;
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::future::Future;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod senders_fleet;
#[cfg(test)]
mod tests;

pub(super) use senders_fleet::*;

/// The most rows of a kind Node reads of a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The milestones that say telemetry arrives (`TELEMETRY_MILESTONES`).
const TELEMETRY_MILESTONES: [&str; 5] = [
    "first_logs_received",
    "first_traces_received",
    "first_metrics_received",
    "first_exceptions_received",
    "first_profiles_received",
];

/// The monitor types whose checks run on probes (`MonitorTypeHelper.isProbableMonitor`).
const PROBE_MONITOR_TYPES: [&str; 15] = [
    "API",
    "Website",
    "IP",
    "Ping",
    "Port",
    "SSL Certificate",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "SQL Query",
    "Database",
    "External Status Page",
];

/// The monitor types that watch telemetry (`MonitorTypeHelper.isTelemetryMonitor`).
const TELEMETRY_MONITOR_TYPES: [&str; 19] = [
    "Logs",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Metrics",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// The object stores Data Observability watches paths of (`OBJECT_STORE_KINDS`).
const OBJECT_STORE_KINDS: [&str; 3] = [
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

/// The cache key a failed certificate order is kept under (`CertificateOrderFailures`).
const ORDER_FAILURE_KEY_PREFIX: &str = "CustomDomainCertificateOrderFailure-";

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Setup Health could not read {what}: {error}"))
}

/// Node's `attempt`: what `read` reads, or `fallback` - said in the log - when it fails.
async fn attempt<T>(
    what: &str,
    read: impl Future<Output = Result<T, DomainError>>,
    fallback: T,
) -> T {
    match read.await {
        Ok(value) => value,
        Err(error) => {
            tracing::error!("Setup health could not read {what}: {error}");
            fallback
        }
    }
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

fn moment(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
}

fn flag(row: &PgRow, column: &str) -> Option<bool> {
    row.try_get::<Option<bool>, _>(column).ok().flatten()
}

fn json(row: &PgRow, column: &str) -> Option<Value> {
    row.try_get::<Option<Value>, _>(column).ok().flatten()
}

fn id(row: &PgRow, column: &str) -> String {
    text(row, column).unwrap_or_default().trim().to_string()
}

/// `new Date(value)` of a string or a moment, as `toISOString` would write it back, or none
/// when it is no moment (the health readers' `readDate`).
fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    parse_js_date(text)
}

/// A string as JavaScript's `Date` reads one: an ISO moment, a date alone (midnight UTC), or
/// an RFC 2822 date.
fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    parse_moment(trimmed)
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|naive| naive.and_utc())
        })
        .or_else(|| {
            DateTime::parse_from_rfc2822(trimmed)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        })
}

/// At most `max` UTF-16 units of `text`, as JavaScript's `slice` cuts it.
fn js_slice(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

// ============================================================================
// Monitors and policies
// ============================================================================

/// A monitor as Setup Health reads it (`readMonitors`).
#[derive(Debug, Clone)]
struct MonitorRow {
    fact: MonitorFact,
}

/// The steps a Host, Kubernetes or Docker monitor watches (`getMonitorWatches`).
fn monitor_watches(monitor_type: Option<&str>, steps: Option<&Value>) -> Vec<MonitorWatch> {
    let (kind, step_key, identifier_field) = match monitor_type {
        Some("Host") => (RecordKind::Host, "hostMonitor", "hostIdentifier"),
        Some("Kubernetes") => (
            RecordKind::KubernetesCluster,
            "kubernetesMonitor",
            "clusterIdentifier",
        ),
        Some("Docker") => (RecordKind::DockerHost, "dockerMonitor", "hostIdentifier"),
        _ => return Vec::new(),
    };
    let Some(items) = steps
        .and_then(|steps| steps.pointer("/value/monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| item.get("value").unwrap_or(item).get(step_key))
        .filter_map(Value::as_object)
        .map(|config| MonitorWatch {
            kind,
            resource_id: config
                .get("resourceId")
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .unwrap_or_default(),
            identifier: config
                .get(identifier_field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
        .collect()
}

async fn read_monitors(pool: &PgPool, project: Uuid) -> Result<Vec<MonitorRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "monitorType", "disableActiveMonitoring",
                  "updatedAt", "isNoProbeEnabledOnThisMonitor",
                  "isAllProbesDisconnectedFromThisMonitor", "monitorSteps"
           FROM "Monitor"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT COALESCE("isArchived", false)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(failed("the monitors"))?;
    Ok(rows
        .iter()
        .map(|row| {
            let monitor_type = text(row, "monitorType").filter(|value| !value.is_empty());
            let is_turned_off = flag(row, "disableActiveMonitoring").unwrap_or(false);
            let steps = json(row, "monitorSteps");
            MonitorRow {
                fact: MonitorFact {
                    id: id(row, "id"),
                    name: text(row, "name").unwrap_or_default(),
                    is_checked_by_probes: monitor_type
                        .as_deref()
                        .is_some_and(|kind| PROBE_MONITOR_TYPES.contains(&kind)),
                    is_turned_off,
                    updated_at: moment(row, "updatedAt"),
                    has_no_probe_on: flag(row, "isNoProbeEnabledOnThisMonitor").unwrap_or(false),
                    are_all_probes_disconnected: flag(
                        row,
                        "isAllProbesDisconnectedFromThisMonitor",
                    )
                    .unwrap_or(false),
                    is_telemetry_monitor: monitor_type
                        .as_deref()
                        .is_some_and(|kind| TELEMETRY_MONITOR_TYPES.contains(&kind)),
                    watches: monitor_watches(monitor_type.as_deref(), steps.as_ref()),
                },
            }
        })
        .collect())
}

async fn read_policies(pool: &PgPool, project: Uuid) -> Result<Vec<PolicyFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "isArchived"
           FROM "OnCallDutyPolicy"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the on-call policies"))?;
    Ok(rows
        .iter()
        .filter(|row| !flag(row, "isArchived").unwrap_or(false))
        .map(|row| PolicyFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
        })
        .filter(|policy| !policy.id.is_empty())
        .collect())
}

/// A responder as Readiness sees them, as a fact (`toResponderFact`): why nothing reaches them
/// read off the first of Readiness's reasons, never worked out again here.
fn responder_fact(person: &PersonReadiness) -> ResponderFact {
    let first_reason = person
        .reasons
        .first()
        .map(String::as_str)
        .unwrap_or_default();
    let reason = if first_reason == readiness::NOT_A_MEMBER[0] {
        ResponderReason::NotAMember
    } else if first_reason == readiness::NOT_JOINED[0] {
        ResponderReason::InvitationNotAccepted
    } else if first_reason == readiness::CANNOT_BE_REACHED {
        // Their methods are verified; the last pages sent to them were not delivered.
        ResponderReason::PagesNotDelivered
    } else {
        ResponderReason::NoVerifiedMethod
    };
    let name = [person.user_name.as_str(), person.user_email.as_str()]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    ResponderFact {
        user_id: person.user_id.trim().to_string(),
        name: name.to_string(),
        is_not_reachable: person.status == ReadinessStatus::NotReachable,
        reason,
        is_missing_phone_method: person.is_missing_phone_method,
    }
}

/// Everybody the project's on-call policies page, as Readiness answers for them
/// (`OnCallReadinessService.getReadinessForProject`).
async fn read_readiness(
    state: &IncidentsDomainState,
    project: Uuid,
    now: DateTime<Utc>,
) -> Result<ReadinessSummary, DomainError> {
    readiness::summary(state.oncall_store.as_ref(), &project.to_string(), None, now).await
}

/// The chains of the project's monitors that check something and are on
/// (`WhoIsToldService.resolveProject`), with every responder's methods as Readiness read them.
async fn read_chains(
    pool: &PgPool,
    state: &IncidentsDomainState,
    settings: &SetupHealthSettings,
    project: Uuid,
    readiness: Option<&ReadinessSummary>,
) -> Result<ProjectChains, DomainError> {
    let monitors = read_chain_monitors(pool, project).await?;
    let server = ServerSettings {
        is_billing_enabled: settings.is_billing_enabled,
        env: settings.env.clone(),
        custom_channels_are_active: settings.custom_channels_are_active(),
    };
    resolve_project(
        pool,
        state,
        &server,
        project,
        &monitors,
        readiness.map(|summary| summary.people.as_slice()),
    )
    .await
}

/// The policies an enabled rule runs (`readPolicyIdsRunByRules`).
async fn read_policy_ids_run_by_rules(
    pool: &PgPool,
    project: Uuid,
) -> Result<HashSet<String>, DomainError> {
    let rules = [
        (
            "IncidentOnCallRule",
            "IncidentOnCallRuleOnCallDutyPolicy",
            "incidentOnCallRuleId",
        ),
        (
            "AlertOnCallRule",
            "AlertOnCallRuleOnCallDutyPolicy",
            "alertOnCallRuleId",
        ),
        (
            "IncidentEpisodeOnCallRule",
            "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
            "incidentEpisodeOnCallRuleId",
        ),
        (
            "AlertEpisodeOnCallRule",
            "AlertEpisodeOnCallRuleOnCallDutyPolicy",
            "alertEpisodeOnCallRuleId",
        ),
        (
            "IncidentGroupingRule",
            "IncidentGroupingRuleOnCallDutyPolicy",
            "incidentGroupingRuleId",
        ),
        (
            "AlertGroupingRule",
            "AlertGroupingRuleOnCallDutyPolicy",
            "alertGroupingRuleId",
        ),
    ];
    let mut ids = HashSet::new();
    for (table, join, column) in rules {
        let sql = format!(
            r#"SELECT DISTINCT j."onCallDutyPolicyId"::text
               FROM "{table}" r JOIN "{join}" j ON j."{column}" = r."_id"
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND r."isEnabled" = true
                 AND j."onCallDutyPolicyId" IS NOT NULL"#
        );
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .fetch_all(pool)
            .await
            .map_err(failed("the on-call rules"))?;
        ids.extend(found);
    }
    Ok(ids)
}

// ============================================================================
// Schedules
// ============================================================================

/// Why nobody is on call in each schedule a policy that is not archived pages
/// (`readSchedules`).
async fn read_schedules(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
    policies: &[PolicyFact],
    now: DateTime<Utc>,
) -> Result<Vec<ScheduleFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT a."onCallDutyPolicyId"::text AS "policyId",
                  a."onCallDutyPolicyScheduleId"::text AS "scheduleId", s."name"
           FROM "OnCallDutyPolicyEscalationRuleSchedule" a
           LEFT JOIN "OnCallDutyPolicySchedule" s
             ON s."_id" = a."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
           WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
           ORDER BY a."createdAt" DESC, a."_id" ASC
           LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the on-call schedules"))?;
    let policy_ids: HashSet<&str> = policies.iter().map(|policy| policy.id.as_str()).collect();
    let mut order: Vec<String> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for row in &rows {
        let schedule_id = id(row, "scheduleId");
        if schedule_id.is_empty() || !policy_ids.contains(id(row, "policyId").as_str()) {
            continue;
        }
        if !names.contains_key(&schedule_id) {
            order.push(schedule_id.clone());
        }
        names.insert(schedule_id, text(row, "name").unwrap_or_default());
    }
    if order.is_empty() {
        return Ok(Vec::new());
    }
    let window_end = now
        .checked_add_signed(Duration::days(SCHEDULE_GAP_LOOKAHEAD_IN_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);

    // Each schedule's layers, the people in them who still have an account, and the one policy
    // it is attached to, if one (`loadResolutionInputsForSchedules`, `buildLayerPropsFromRows`).
    let schedule_uuids: Vec<Uuid> = order
        .iter()
        .filter_map(|schedule| Uuid::parse_str(schedule).ok())
        .collect();
    let attachments: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "onCallDutyPolicyScheduleId"::text, "onCallDutyPolicyId"::text
           FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "onCallDutyPolicyScheduleId" = ANY($1) AND "deletedAt" IS NULL
             AND "onCallDutyPolicyId" IS NOT NULL"#,
    )
    .bind(&schedule_uuids)
    .fetch_all(pool)
    .await
    .map_err(failed("the on-call schedules' policies"))?;
    let mut policies_of: HashMap<String, HashSet<String>> = HashMap::new();
    for (schedule, policy) in attachments {
        policies_of.entry(schedule).or_default().insert(policy);
    }

    let mut prepared: Vec<(crate::state::OnCallScheduleRecord, ScheduleInputs)> = Vec::new();
    for schedule_id in &order {
        let Some(schedule) = state.oncall_store.get_schedule(schedule_id).await? else {
            continue;
        };
        let layers = state
            .escalation_engine
            .build_layer_inputs(&schedule)
            .await?;
        prepared.push((
            schedule,
            ScheduleInputs {
                layer_count: layers.len(),
                layers,
                assigned_user_count: 0,
                user_ids: Vec::new(),
                covers_only_active_hours: false,
                base_policy_id: None,
            },
        ));
    }
    let listed_users: Vec<Uuid> = prepared
        .iter()
        .flat_map(|(_, inputs)| inputs.layers.iter().flat_map(|layer| layer.users.iter()))
        .filter_map(|user| Uuid::parse_str(user).ok())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let existing: HashSet<String> = if listed_users.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "_id"::text FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&listed_users)
        .fetch_all(pool)
        .await
        .map_err(failed("the people in the on-call schedules"))?
        .into_iter()
        .collect()
    };
    for (schedule, inputs) in &mut prepared {
        let mut people: Vec<String> = Vec::new();
        for layer in &mut inputs.layers {
            layer
                .users
                .retain(|user| existing.contains(&user.to_ascii_lowercase()));
            for user in &layer.users {
                if !people.contains(user) {
                    people.push(user.clone());
                }
            }
        }
        inputs.assigned_user_count = people.len();
        inputs.user_ids = people;
        inputs.covers_only_active_hours = schedule.covers_only_active_hours;
        inputs.base_policy_id = policies_of
            .get(&schedule.id.to_ascii_lowercase())
            .filter(|policies| policies.len() == 1)
            .and_then(|policies| policies.iter().next().cloned());
    }

    // The overrides of the schedules' projects over every schedule's expansion
    // (`loadOverridesForProjects`): each schedule picks its own of them.
    let mut earliest: Option<DateTime<Utc>> = None;
    let mut latest: Option<DateTime<Utc>> = None;
    for (_, inputs) in &prepared {
        let (start, end) = if inputs.layers.is_empty() {
            (now, window_end)
        } else {
            expansion_window(&inputs.layers, now, window_end)
        };
        if earliest.is_none_or(|known| is_before(start, known)) {
            earliest = Some(start);
        }
        if latest.is_none_or(|known| is_after(end, known)) {
            latest = Some(end);
        }
    }
    let mut overrides_of: HashMap<String, Vec<UserOverrideRecord>> = HashMap::new();
    let mut facts = Vec::new();
    for (schedule, inputs) in &prepared {
        let project_key = schedule.project_id.to_ascii_lowercase();
        if !overrides_of.contains_key(&project_key) {
            let found: Vec<UserOverrideRecord> = state
                .oncall_store
                .list_overrides(&schedule.project_id)
                .await?
                .into_iter()
                .map(|stored| stored.record)
                .filter(|record| {
                    earliest.is_some_and(|start| record.ends_at >= start)
                        && latest.is_some_and(|end| record.starts_at <= end)
                })
                .take(usize::try_from(LIMIT_PER_PROJECT).unwrap_or(usize::MAX))
                .collect();
            overrides_of.insert(project_key.clone(), found);
        }
        let overrides = overrides_of
            .get(&project_key)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let (reason, gap_starts_at) = schedule_reason_over_week(inputs, overrides, now);
        let name = names
            .get(&schedule.id.to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| schedule.name.clone());
        facts.push(ScheduleFact {
            id: schedule.id.clone(),
            name,
            reason,
            gap_starts_at,
        });
    }
    Ok(facts)
}

// ============================================================================
// The project, its products, its balance
// ============================================================================

/// The project's columns Setup Health reads.
#[derive(Debug, Clone)]
struct ProjectRow {
    balance_in_usd_cents: Option<i32>,
    is_auto_recharge_on: Option<bool>,
    recharge_below_in_usd: Option<i32>,
    product_settings: Option<Value>,
}

async fn read_project(pool: &PgPool, project: Uuid) -> Result<Option<ProjectRow>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "smsOrCallCurrentBalanceInUSDCents", "enableAutoRechargeSmsOrCallBalance",
                  "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD", "productSettings"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(failed("the project"))?;
    Ok(row.map(|row| ProjectRow {
        balance_in_usd_cents: row
            .try_get::<Option<i32>, _>("smsOrCallCurrentBalanceInUSDCents")
            .ok()
            .flatten(),
        is_auto_recharge_on: flag(&row, "enableAutoRechargeSmsOrCallBalance"),
        recharge_below_in_usd: row
            .try_get::<Option<i32>, _>("autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD")
            .ok()
            .flatten(),
        product_settings: json(&row, "productSettings"),
    }))
}

/// OneUptime Cloud: the balance pages are paid from (`toBalanceFact`).
fn balance_fact(
    settings: &SetupHealthSettings,
    project: Option<&ProjectRow>,
) -> Option<BalanceFact> {
    if !settings.is_billing_enabled {
        return None;
    }
    let project = project?;
    let recharge_below = project
        .recharge_below_in_usd
        .filter(|value| *value != 0)
        .unwrap_or(10);
    Some(BalanceFact {
        balance_in_usd_cents: i64::from(project.balance_in_usd_cents.unwrap_or(0)),
        is_auto_recharge_on: project.is_auto_recharge_on.unwrap_or(false),
        low_balance_in_usd_cents: i64::from(recharge_below) * 100,
    })
}

/// The products whose facts Setup Health reads.
const READ_PRODUCTS: [ProductKey; 12] = [
    ProductKey::Monitors,
    ProductKey::Network,
    ProductKey::Runbooks,
    ProductKey::Kubernetes,
    ProductKey::Code,
    ProductKey::Hosts,
    ProductKey::Docker,
    ProductKey::Cloud,
    ProductKey::Dashboards,
    ProductKey::Forms,
    ProductKey::SecurityEvents,
    ProductKey::DataObservability,
];

/// Which of [`READ_PRODUCTS`] the project has something of
/// (`ProjectProductsService.getProjectUsage`).
async fn read_usage(pool: &PgPool, project: Uuid) -> Result<HashSet<ProductKey>, DomainError> {
    let exists = |table: &str, where_: &str| {
        format!(
            r#"EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL{where_})"#
        )
    };
    let sql = format!(
        r#"SELECT {monitors} AS "monitors", {network} AS "network", {runbooks} AS "runbooks",
                  {kubernetes} AS "kubernetes", {code} AS "code", {hosts} AS "hosts",
                  {docker} AS "docker", {cloud} AS "cloud", {dashboards} AS "dashboards",
                  {forms} AS "forms",
                  ({security} OR {logs} OR {telemetry}) AS "security-events",
                  {data} AS "data-observability""#,
        monitors = exists("Monitor", ""),
        network = exists("NetworkDevice", ""),
        runbooks = exists("Runbook", ""),
        kubernetes = exists("KubernetesCluster", ""),
        code = exists("CodeRepository", ""),
        hosts = exists("Host", ""),
        docker = exists("DockerHost", ""),
        cloud = exists("CloudConnection", ""),
        dashboards = exists("Dashboard", ""),
        forms = exists("Form", ""),
        security = exists("SecurityEventConnection", r#" AND ("isEnabled" = true)"#),
        logs = exists("SecurityLogSource", r#" AND ("isEnabled" = true)"#),
        telemetry = exists("SecurityTelemetrySource", r#" AND ("isEnabled" = true)"#),
        data = exists(
            "DataStore",
            r#" AND ("isArchived" = false AND ("kind" = ANY($2) OR ("kind" = ANY($3) AND "watchedPaths" IS NOT NULL)))"#,
        ),
    );
    let data_kinds: Vec<&str> = ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS.to_vec();
    let object_kinds: Vec<&str> = OBJECT_STORE_KINDS.to_vec();
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(&data_kinds)
        .bind(&object_kinds)
        .fetch_one(pool)
        .await
        .map_err(failed("the project's active products"))?;
    Ok(READ_PRODUCTS
        .into_iter()
        .filter(|product| flag(&row, product.as_str()).unwrap_or(false))
        .collect())
}

/// Whether the project hides `product` from its menus (`getHiddenProducts` of
/// `parseProjectProductSettings`): settings a member chose, not the old goals'.
fn is_hidden(product_settings: Option<&Value>, product: ProductKey) -> bool {
    let Some(settings) = product_settings.and_then(Value::as_object) else {
        return false;
    };
    if settings.get("chosenBy").and_then(Value::as_str) == Some("goals") {
        return false;
    }
    let Some(hidden) = settings.get("hidden").and_then(Value::as_array) else {
        return false;
    };
    !matches!(
        product,
        ProductKey::Users | ProductKey::Teams | ProductKey::ProjectSettings
    ) && hidden
        .iter()
        .any(|value| value.as_str() == Some(product.as_str()))
}

/// The products the project uses that are on and shown (`readActiveProductChecker`): none
/// known when what it uses could not be read.
async fn read_active_products(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
    project_row: Option<&ProjectRow>,
) -> Option<HashSet<ProductKey>> {
    let usage = attempt(
        "the project's active products",
        async { read_usage(pool, project).await.map(Some) },
        None,
    )
    .await?;
    let mut active = HashSet::new();
    for product in usage {
        let is_off = state
            .assert_product_enabled(None, product.as_str())
            .await
            .is_err();
        let hidden = is_hidden(
            project_row.and_then(|row| row.product_settings.as_ref()),
            product,
        );
        if !is_off && !hidden {
            active.insert(product);
        }
    }
    Some(active)
}

// ============================================================================
// Server email (self-hosted)
// ============================================================================

/// The columns each email server type is sent with (`SERVER_EMAIL_TYPE_COLUMNS`), and the
/// choices they fall back to (`EMAIL_CHOICE_DEFAULTS`).
fn email_type_columns(server_type: &str) -> &'static [(&'static str, &'static str)] {
    match server_type {
        "Sendgrid" => &[
            ("sendgridApiKey", ""),
            ("sendgridFromEmail", ""),
            ("sendgridFromName", ""),
        ],
        "Amazon SES" => &[
            ("amazonSesAuthenticationType", "Access Key"),
            ("amazonSesAccessKeyId", ""),
            ("amazonSesSecretAccessKey", ""),
            ("amazonSesRegion", ""),
            ("amazonSesFromEmail", ""),
            ("amazonSesFromName", ""),
        ],
        "Mailgun" => &[
            ("mailgunApiKey", ""),
            ("mailgunDomain", ""),
            ("mailgunRegion", "US"),
            ("mailgunFromEmail", ""),
            ("mailgunFromName", ""),
        ],
        "Postmark" => &[
            ("postmarkServerToken", ""),
            ("postmarkFromEmail", ""),
            ("postmarkFromName", ""),
        ],
        "Resend" => &[
            ("resendApiKey", ""),
            ("resendFromEmail", ""),
            ("resendFromName", ""),
        ],
        _ => &[
            ("smtpTransportType", "SMTP"),
            ("smtpHost", ""),
            ("smtpPort", ""),
            ("isSMTPSecure", "false"),
            ("smtpAuthType", "Username and Password"),
            ("smtpUsername", ""),
            ("smtpPassword", ""),
            ("smtpOAuthProviderType", "Client Credentials"),
            ("smtpClientId", ""),
            ("smtpClientSecret", ""),
            ("smtpTokenUrl", ""),
            ("smtpScope", ""),
            ("smtpFromEmail", ""),
            ("smtpFromName", ""),
        ],
    }
}

/// Email settings as a list of texts (`ServerSendingSettings.describeEmailSettings`): the Email
/// Server Type - Custom SMTP when none is picked - and each column that type sends with, a
/// choice left empty as the one the senders take for it. `None` is settings that send nothing.
fn describe_email_settings(columns: Option<&HashMap<&'static str, Option<String>>>) -> Vec<String> {
    let Some(columns) = columns else {
        return vec!["email".to_string(), "sends-nothing".to_string()];
    };
    let written = |column: &str| columns.get(column).cloned().flatten().unwrap_or_default();
    let server_type = Some(written("emailServerType"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Custom SMTP".to_string());
    let known_type = [
        "Sendgrid",
        "Custom SMTP",
        "Amazon SES",
        "Mailgun",
        "Postmark",
        "Resend",
    ]
    .contains(&server_type.as_str());
    let type_columns = email_type_columns(if known_type {
        &server_type
    } else {
        "Custom SMTP"
    });
    let mut parts = vec!["email".to_string(), server_type];
    for (column, default) in type_columns {
        let value = written(column);
        parts.push(if value.is_empty() {
            (*default).to_string()
        } else {
            value
        });
    }
    parts
}

/// A keyed hash of settings described as `parts` (`ServerSendingSettings.fingerprint`): each
/// part length-prefixed, so no two settings read alike, under the server's encryption secret.
fn settings_fingerprint(parts: &[String], secret: &str) -> Option<String> {
    let message: String = std::iter::once("server-sending-settings:v1")
        .chain(parts.iter().map(String::as_str))
        .map(|part| format!("{}:{part}", part.encode_utf16().count()))
        .collect();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(message.as_bytes());
    Some(hex::encode(mac.finalize().into_bytes()))
}

/// The saved settings' fingerprint (`ServerSendingSettings.fingerprint` of
/// `describeEmailSettings`): what a recorded failure says it was learned with.
fn email_settings_fingerprint(
    columns: &HashMap<&'static str, Option<String>>,
    secret: &str,
) -> Option<String> {
    settings_fingerprint(&describe_email_settings(Some(columns)), secret)
}

/// The email columns of the settings the `GLOBAL_EMAIL_` variables give, as text, the way the
/// saved row's are read: `describeEmailSettings` reads settings alike wherever they were set.
fn environment_columns(settings: &ServerEmailSettings) -> HashMap<&'static str, Option<String>> {
    let text = |value: &Option<String>| value.clone();
    HashMap::from([
        ("emailServerType", text(&settings.email_server_type)),
        ("smtpTransportType", text(&settings.smtp_transport_type)),
        ("smtpHost", text(&settings.smtp_host)),
        ("smtpPort", settings.smtp_port.map(|port| port.to_string())),
        (
            "isSMTPSecure",
            settings.is_smtp_secure.map(|secure| secure.to_string()),
        ),
        ("smtpAuthType", text(&settings.smtp_auth_type)),
        ("smtpUsername", text(&settings.smtp_username)),
        ("smtpPassword", text(&settings.smtp_password)),
        (
            "smtpOAuthProviderType",
            text(&settings.smtp_oauth_provider_type),
        ),
        ("smtpClientId", text(&settings.smtp_client_id)),
        ("smtpClientSecret", text(&settings.smtp_client_secret)),
        ("smtpTokenUrl", text(&settings.smtp_token_url)),
        ("smtpScope", text(&settings.smtp_scope)),
        ("smtpFromEmail", text(&settings.smtp_from_email)),
        ("smtpFromName", text(&settings.smtp_from_name)),
        ("sendgridApiKey", text(&settings.sendgrid_api_key)),
        ("sendgridFromEmail", text(&settings.sendgrid_from_email)),
        ("sendgridFromName", text(&settings.sendgrid_from_name)),
        (
            "amazonSesAuthenticationType",
            text(&settings.amazon_ses_authentication_type),
        ),
        (
            "amazonSesAccessKeyId",
            text(&settings.amazon_ses_access_key_id),
        ),
        (
            "amazonSesSecretAccessKey",
            text(&settings.amazon_ses_secret_access_key),
        ),
        ("amazonSesRegion", text(&settings.amazon_ses_region)),
        ("amazonSesFromEmail", text(&settings.amazon_ses_from_email)),
        ("amazonSesFromName", text(&settings.amazon_ses_from_name)),
        ("mailgunApiKey", text(&settings.mailgun_api_key)),
        ("mailgunDomain", text(&settings.mailgun_domain)),
        ("mailgunRegion", text(&settings.mailgun_region)),
        ("mailgunFromEmail", text(&settings.mailgun_from_email)),
        ("mailgunFromName", text(&settings.mailgun_from_name)),
        ("postmarkServerToken", text(&settings.postmark_server_token)),
        ("postmarkFromEmail", text(&settings.postmark_from_email)),
        ("postmarkFromName", text(&settings.postmark_from_name)),
        ("resendApiKey", text(&settings.resend_api_key)),
        ("resendFromEmail", text(&settings.resend_from_email)),
        ("resendFromName", text(&settings.resend_from_name)),
    ])
}

/// What the `GLOBAL_EMAIL_` variables in the server's environment say
/// (`ServerEmailEnvironment.read(process.env)`).
fn read_email_environment(env: &EnvSource) -> ServerEmailEnvironmentReading {
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    read_server_email_environment(&values)
}

/// The fingerprint of the settings the server sends email with now (`getEmailFingerprints`'s
/// `current`, of `toServerEmailSettings`): those the `GLOBAL_EMAIL_` variables give once
/// `GLOBAL_EMAIL_SERVER_TYPE` is set - settings that send nothing while something is wrong
/// with them - else the saved ones, no row being one that holds nothing.
fn current_email_fingerprint(
    saved: Option<&HashMap<&'static str, Option<String>>>,
    environment: &ServerEmailEnvironmentReading,
    secret: &str,
) -> Option<String> {
    let nothing_saved = HashMap::new();
    if !environment.is_set {
        return email_settings_fingerprint(saved.unwrap_or(&nothing_saved), secret);
    }
    let set = environment
        .settings
        .as_ref()
        .filter(|_| environment.is_usable())
        .map(environment_columns);
    settings_fingerprint(&describe_email_settings(set.as_ref()), secret)
}

/// The `GlobalConfig` columns the email setup and its fingerprint are read from.
const EMAIL_COLUMNS: [&str; 35] = [
    "emailServerType",
    "smtpTransportType",
    "smtpHost",
    "smtpPort",
    "isSMTPSecure",
    "smtpAuthType",
    "smtpUsername",
    "smtpPassword",
    "smtpOAuthProviderType",
    "smtpClientId",
    "smtpClientSecret",
    "smtpTokenUrl",
    "smtpScope",
    "smtpFromEmail",
    "smtpFromName",
    "sendgridApiKey",
    "sendgridFromEmail",
    "sendgridFromName",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRegion",
    "amazonSesFromEmail",
    "amazonSesFromName",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "mailgunFromEmail",
    "mailgunFromName",
    "postmarkServerToken",
    "postmarkFromEmail",
    "postmarkFromName",
    "resendApiKey",
    "resendFromEmail",
    "resendFromName",
];

/// The columns kept encrypted.
const ENCRYPTED_EMAIL_COLUMNS: [&str; 7] = [
    "smtpPassword",
    "smtpClientSecret",
    "sendgridApiKey",
    "amazonSesSecretAccessKey",
    "mailgunApiKey",
    "postmarkServerToken",
    "resendApiKey",
];

/// The server's email settings as saved, and its sending health.
async fn read_server_email_row(
    pool: &PgPool,
    secret: &str,
    previous_secret: Option<&str>,
) -> Result<Option<(HashMap<&'static str, Option<String>>, Option<Value>)>, DomainError> {
    let columns: Vec<String> = EMAIL_COLUMNS
        .iter()
        .map(|column| format!(r#""{column}"::text AS "{column}""#))
        .collect();
    let sql = format!(
        r#"SELECT {}, "serverSendingHealth" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        columns.join(", ")
    );
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await
        .map_err(failed("what the server can send"))?
    else {
        return Ok(None);
    };
    let mut values: HashMap<&'static str, Option<String>> = HashMap::new();
    for column in EMAIL_COLUMNS {
        let mut value = text(&row, column);
        if ENCRYPTED_EMAIL_COLUMNS.contains(&column) {
            value = value.map(|written| {
                if written.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
                    ou_crypto::decrypt_with_rotation(&written, secret, previous_secret)
                        .unwrap_or_default()
                } else {
                    written
                }
            });
        }
        values.insert(column, value);
    }
    Ok(Some((values, json(&row, "serverSendingHealth"))))
}

/// Whether the server can send email (`readServerCanSendEmail`: `canServerSendBy` of
/// `ServerSendingStatus.getStatuses()`): not while it is not set up or is failing. `None` on
/// OneUptime Cloud, or when what the server remembers could not be read.
pub(crate) async fn read_server_can_send_email(
    pool: &PgPool,
    is_billing_enabled: bool,
    env: &EnvSource,
    secret: &str,
) -> Option<bool> {
    if is_billing_enabled {
        return None;
    }
    let previous_secret = env.previous_encryption_secret();
    let row = match read_server_email_row(pool, secret, previous_secret.as_deref()).await {
        Ok(row) => row,
        Err(error) => {
            tracing::debug!("Setup health could not read what the server can send: {error}");
            return None;
        }
    };
    let config = row.as_ref().map(|(columns, health)| {
        let get = |column: &str| columns.get(column).cloned().flatten();
        ou_auth::server_sending::ServerEmailConfig {
            email_server_type: get("emailServerType"),
            smtp_transport_type: get("smtpTransportType"),
            smtp_auth_type: get("smtpAuthType"),
            smtp_host: get("smtpHost"),
            smtp_port: get("smtpPort").and_then(|port| port.parse().ok()),
            smtp_username: get("smtpUsername"),
            smtp_password: get("smtpPassword"),
            smtp_from_email: get("smtpFromEmail"),
            smtp_from_name: get("smtpFromName"),
            smtp_client_id: get("smtpClientId"),
            smtp_client_secret: get("smtpClientSecret"),
            smtp_token_url: get("smtpTokenUrl"),
            sendgrid_api_key: get("sendgridApiKey"),
            sendgrid_from_email: get("sendgridFromEmail"),
            sendgrid_from_name: get("sendgridFromName"),
            amazon_ses_authentication_type: get("amazonSesAuthenticationType"),
            amazon_ses_access_key_id: get("amazonSesAccessKeyId"),
            amazon_ses_secret_access_key: get("amazonSesSecretAccessKey"),
            amazon_ses_region: get("amazonSesRegion"),
            amazon_ses_from_email: get("amazonSesFromEmail"),
            mailgun_api_key: get("mailgunApiKey"),
            mailgun_domain: get("mailgunDomain"),
            mailgun_from_email: get("mailgunFromEmail"),
            postmark_server_token: get("postmarkServerToken"),
            postmark_from_email: get("postmarkFromEmail"),
            resend_api_key: get("resendApiKey"),
            resend_from_email: get("resendFromEmail"),
            server_sending_health: health.clone(),
        }
    });
    if ou_auth::server_sending::email_setup_problem(config.as_ref(), env).is_some() {
        return Some(false);
    }
    let entry = row
        .as_ref()
        .and_then(|(_, health)| health.as_ref())
        .and_then(Value::as_object)
        .and_then(|health| health.get("email"))
        .and_then(Value::as_object);
    let Some(entry) = entry else {
        return Some(true);
    };
    // Failing (`ServerSendingStatusUtil.getState`): sending fails, deliveries fail, or the
    // provider refused the credentials.
    let is_failing = read_date(entry.get("failingSince")).is_some()
        || read_date(entry.get("deliveryFailingSince")).is_some()
        || entry
            .get("credentialsProblem")
            .and_then(Value::as_str)
            .is_some_and(|problem| !problem.split_whitespace().collect::<Vec<_>>().is_empty());
    if !is_failing {
        // Working or untested, whichever settings it was learned with.
        return Some(true);
    }
    // Only a failure learned with the settings the server sends with now counts
    // (`getCurrentEntry`): Node marks what it remembers with their fingerprint.
    let learned_with = entry
        .get("settingsFingerprint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|fingerprint| !fingerprint.is_empty() && fingerprint.len() <= 128);
    let Some(learned_with) = learned_with else {
        // Unmarked. Node read such an entry as learned with the saved settings, written
        // before it marked what it remembered; this server writes every entry unmarked, with
        // the settings it sends with now - the `GLOBAL_EMAIL_` variables' once they are set
        // (`ou_workers::executors::server_sending_states` reads them as they are too). Read as
        // the saved settings', a failure the variables' settings met would say email works.
        return Some(false);
    };
    let environment = read_email_environment(env);
    let current = current_email_fingerprint(
        row.as_ref().map(|(columns, _)| columns),
        &environment,
        secret,
    );
    // Learned with other settings, it is read as nothing remembered of these: untested.
    Some(!current.is_none_or(|current| current == learned_with))
}

#[cfg(test)]
mod facts_helpers_tests;
