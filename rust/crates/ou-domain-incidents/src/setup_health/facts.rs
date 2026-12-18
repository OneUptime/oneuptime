//! What Setup Health reads of a project to work its findings out
//! (`SetupHealthService.readFacts`): each read as Node makes it, the reads Node lets fail
//! (`attempt`) logged and left at what Node leaves them at, the others failing the answer.
//!
//! It also reads what would make an answer leave something out ([`Blockers`]): the monitors
//! whose incidents and alerts Node would follow to whoever they page. The service refuses the
//! answers they would change.

use super::model::{
    parse_moment, BalanceFact, CertificateEndingReason, CollectorResourceFact, ConnectionFact,
    Dismissal, DomainCertificateFact, DomainCertificateNoticeFact, DomainFact, DomainParent, Facts,
    FleetFacts, IngestionKeyFact, MonitorFact, MonitorWatch, OwnersFact, PolicyFact, ProbeFact,
    ProjectSenderFact, RecordKind, ResponderFact, ResponderReason, RunnerFact, ScheduleFact,
    StatusPageFact, TwilioFailing, WorkspaceFact, WorkspaceRuleFact, HOST_COLLECTOR_PINNED_VERSION,
    SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
};
use super::schedule::{
    expansion_window, is_after, is_before, schedule_reason_over_week, ScheduleInputs,
};
use super::SetupHealthSettings;
use crate::readiness::{self, PersonReadiness, ReadinessSummary, Status as ReadinessStatus};
use crate::schedule_math::UserOverrideRecord;
use crate::state::{DomainError, IncidentsDomainState};
use crate::who_is_told::context::ServerSettings;
use crate::who_is_told::resolve::{read_chain_monitors, resolve_project, ProjectChains};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ou_config::EnvSource;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_settings::{
    read_server_email_environment, ServerEmailEnvironmentReading, ServerEmailSettings,
    SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use serde_json::Value;
use sha2::Sha256;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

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

/// What makes an answer leave something out, read beside the facts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blockers {
    /// The monitors whose chains leave out what an owner or label rule inherits from a
    /// resource other than the monitor (`ProjectChains::leaves_out_resources`): every chain
    /// monitor of a project with such a rule, none otherwise.
    pub chain_monitor_ids: HashSet<String>,
}

/// The facts, and what they leave out.
#[derive(Debug, Clone)]
pub struct ReadFacts {
    /// The facts.
    pub facts: Facts,
    /// What they leave out.
    pub blockers: Blockers,
}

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
                    ou_crypto::decrypt(&written, secret).unwrap_or_default()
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
    let row = match read_server_email_row(pool, secret).await {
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

// ============================================================================
// Project senders
// ============================================================================

/// One part's sending health (`ProjectSendingHealthUtil.readEntry`).
#[derive(Debug, Clone, Default)]
struct SendingEntry {
    last_failed_at: Option<DateTime<Utc>>,
    failing_since: Option<DateTime<Utc>>,
    last_failure: Option<String>,
    error_code: Option<String>,
}

fn read_sending_entry(value: &Value) -> SendingEntry {
    let Some(entry) = value.as_object() else {
        return SendingEntry::default();
    };
    SendingEntry {
        last_failed_at: read_date(entry.get("lastFailedAt")),
        failing_since: read_date(entry.get("failingSince")),
        last_failure: entry
            .get("lastFailure")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|failure| !failure.is_empty())
            .map(|failure| js_slice(failure, 500)),
        error_code: match entry.get("errorCode") {
            Some(Value::String(code)) => Some(code.trim().to_string()),
            Some(Value::Number(code)) => Some(code.to_string()),
            _ => None,
        }
        .filter(|code| !code.is_empty() && code.encode_utf16().count() <= 32),
    }
}

/// A sender's status over its parts (`ProjectSenderStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SenderStatus {
    /// Since when it has failed: its earliest failing part's.
    failing_since: Option<DateTime<Utc>>,
    /// Its newest failure's words.
    last_failure: Option<String>,
    /// Its newest failure's error code.
    error_code: Option<String>,
    /// The parts failing.
    failing_parts: Vec<&'static str>,
}

/// A sender's status over `parts` (`ProjectSendingHealthUtil.getStatus`): since when it has
/// failed, its newest failure, and the parts failing.
fn sender_status(health: Option<&Value>, parts: &[&'static str]) -> SenderStatus {
    let mut failing_since: Option<DateTime<Utc>> = None;
    let mut newest: Option<SendingEntry> = None;
    let mut failing_parts = Vec::new();
    for part in parts {
        let entry = health
            .and_then(Value::as_object)
            .and_then(|health| health.get(*part))
            .filter(|value| value.is_object())
            .map(read_sending_entry)
            .unwrap_or_default();
        let Some(since) = entry.failing_since else {
            continue;
        };
        failing_parts.push(*part);
        if failing_since.is_none_or(|known| since < known) {
            failing_since = Some(since);
        }
        let is_newer = match &newest {
            None => true,
            Some(known) => match (known.last_failed_at, entry.last_failed_at) {
                (_, None) => known.last_failed_at.is_none(),
                (None, Some(_)) => true,
                (Some(a), Some(b)) => b >= a,
            },
        };
        if is_newer {
            newest = Some(entry);
        }
    }
    let (last_failure, error_code) = newest
        .map(|entry| (entry.last_failure, entry.error_code))
        .unwrap_or_default();
    SenderStatus {
        failing_since,
        last_failure,
        error_code,
        failing_parts,
    }
}

/// Which of a Twilio config's messages fail (`getTwilioFailing`).
fn twilio_failing(failing_parts: &[&str], used_for: Option<&str>) -> Option<TwilioFailing> {
    if failing_parts.is_empty() {
        return None;
    }
    let sms = failing_parts.contains(&"sms");
    let call = failing_parts.contains(&"call");
    if failing_parts.contains(&"account") {
        return Some(match used_for {
            Some("SMS only") => TwilioFailing::Sms,
            Some("Calls only") => TwilioFailing::Calls,
            _ => TwilioFailing::SmsAndCalls,
        });
    }
    Some(if sms && call {
        TwilioFailing::SmsAndCalls
    } else if sms {
        TwilioFailing::Sms
    } else {
        TwilioFailing::Calls
    })
}

async fn read_project_senders(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<ProjectSenderFact>, DomainError> {
    let mut senders = Vec::new();
    let twilio = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "usedFor", "sendingHealth"
           FROM "ProjectCallSMSConfig" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project's own Twilio configs"))?;
    for row in &twilio {
        let health = json(row, "sendingHealth");
        let status = sender_status(health.as_ref(), &["account", "sms", "call"]);
        let failing = twilio_failing(&status.failing_parts, text(row, "usedFor").as_deref());
        let (Some(failing), Some(since)) = (failing, status.failing_since) else {
            continue;
        };
        senders.push(ProjectSenderFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind: RecordKind::ProjectCallSMSConfig,
            failing: failing.as_str().to_string(),
            failing_since: super::model::iso(since),
            last_failure: status.last_failure,
            error_code: status.error_code,
        });
    }
    let smtp = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "sendingHealth"
           FROM "ProjectSMTPConfig" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project's own mail servers"))?;
    for row in &smtp {
        let health = json(row, "sendingHealth");
        let status = sender_status(health.as_ref(), &["email"]);
        let Some(since) = status.failing_since else {
            continue;
        };
        senders.push(ProjectSenderFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind: RecordKind::ProjectSmtpConfig,
            failing: String::new(),
            failing_since: super::model::iso(since),
            last_failure: status.last_failure,
            error_code: status.error_code,
        });
    }
    Ok(senders)
}

// ============================================================================
// Status pages and custom domains
// ============================================================================

async fn read_status_pages(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<StatusPageFact>, DomainError> {
    let pages = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "isArchived" FROM "StatusPage"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the status pages"))?;
    let live: Vec<&PgRow> = pages
        .iter()
        .filter(|row| !flag(row, "isArchived").unwrap_or(false) && !id(row, "id").is_empty())
        .collect();
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let counts: HashMap<String, i64> = sqlx::query_as::<_, (Option<String>, i64)>(
        r#"SELECT "statusPageId"::text, COUNT(*) FROM "StatusPageResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL GROUP BY "statusPageId""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(failed("the status pages' resources"))?
    .into_iter()
    .filter_map(|(page, count)| page.map(|page| (page, count)))
    .collect();
    Ok(live
        .into_iter()
        .map(|row| {
            let page = id(row, "id");
            StatusPageFact {
                resource_count: counts
                    .get(&page)
                    .and_then(|count| usize::try_from(*count).ok())
                    .unwrap_or(0),
                name: text(row, "name").unwrap_or_default(),
                id: page,
            }
        })
        .collect())
}

/// A status page domain's notice that its free certificate is ending
/// (`certificateNoticeOf` of `CustomDomainCertificateNoticeUtil.parse`).
fn certificate_notice(value: Option<&Value>) -> Option<DomainCertificateNoticeFact> {
    let notice = value?.as_object()?;
    let reason = match notice.get("state").and_then(Value::as_str)? {
        "renewal-failing" => CertificateEndingReason::RenewalFailing,
        "cname-removed" => CertificateEndingReason::CnameRemoved,
        "uploaded-expires-soon" | "uploaded-expires-this-week" => return None,
        _ => return None,
    };
    let why = notice.get("reason").and_then(Value::as_str)?;
    let stops_working_at = js_date_of(notice.get("stopsWorkingAt"))?;
    js_date_of(notice.get("foundAt"))?;
    Some(DomainCertificateNoticeFact {
        reason,
        why: why.to_string(),
        stops_working_at: super::model::iso(stops_working_at),
    })
}

/// `toDate` of the notice: a moment of a string or a number, none for a falsy one.
fn js_date_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    match value? {
        Value::String(text) if !text.is_empty() => parse_js_date(text),
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| *ms != 0.0 && ms.is_finite())
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms.trunc() as i64)),
        _ => None,
    }
}

async fn read_domains(
    pool: &PgPool,
    project: Uuid,
    parent: DomainParent,
) -> Result<Vec<DomainFact>, DomainError> {
    let (table, parent_table, parent_column, notice) = match parent {
        DomainParent::StatusPage => (
            "StatusPageDomain",
            "StatusPage",
            "statusPageId",
            r#", d."certificateNotice""#,
        ),
        DomainParent::Dashboard => ("DashboardDomain", "Dashboard", "dashboardId", ""),
        DomainParent::Form => ("FormDomain", "Form", "formId", ""),
    };
    let sql = format!(
        r#"SELECT d."_id"::text AS "id", d."fullDomain", d."{parent_column}"::text AS "parentId",
                  p."name" AS "parentName", d."isCnameVerified", d."isCustomCertificate",
                  d."customCertificateExpiresAt", d."createdAt"{notice}
           FROM "{table}" d
           LEFT JOIN "{parent_table}" p ON p."_id" = d."{parent_column}" AND p."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
           ORDER BY d."createdAt" DESC, d."_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed("the custom domains"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty() && !id(row, "parentId").is_empty())
        .map(|row| DomainFact {
            parent,
            id: id(row, "id"),
            full_domain: text(row, "fullDomain").unwrap_or_default(),
            parent_id: id(row, "parentId"),
            parent_name: text(row, "parentName").unwrap_or_default(),
            is_cname_verified: flag(row, "isCnameVerified").unwrap_or(false),
            created_at: moment(row, "createdAt"),
            is_custom_certificate: flag(row, "isCustomCertificate").unwrap_or(false),
            uploaded_certificate_expires_at: moment(row, "customCertificateExpiresAt"),
            certificate: None,
            certificate_notice: if parent == DomainParent::StatusPage {
                certificate_notice(json(row, "certificateNotice").as_ref())
            } else {
                None
            },
        })
        .collect())
}

/// Node's `normalizeDomain`: trimmed, lower case, without trailing dots.
fn normalize_domain(domain: &str) -> String {
    let mut name = domain.trim().to_ascii_lowercase();
    while name.ends_with('.') {
        name.pop();
    }
    name
}

/// Whether a domain's free certificate is looked up (`needsLookup`).
fn needs_lookup(domain: &DomainFact) -> bool {
    domain.is_cname_verified && !domain.is_custom_certificate && !domain.full_domain.is_empty()
}

/// Each name's certificate expiry and whether its last order failed
/// (`CertificateOrder.getCertificateStates`).
async fn certificate_states(
    pool: &PgPool,
    cache: Option<&Arc<dyn ou_cache::CacheBackend>>,
    names: &[String],
) -> Result<HashMap<String, (Option<DateTime<Utc>>, bool)>, DomainError> {
    let expiries: HashMap<String, DateTime<Utc>> = sqlx::query_as::<_, (String, DateTime<Utc>)>(
        r#"SELECT LOWER("domain"), "expiresAt" FROM "AcmeCertificate"
           WHERE LOWER("domain") = ANY($1) AND "deletedAt" IS NULL AND "expiresAt" IS NOT NULL"#,
    )
    .bind(names)
    .fetch_all(pool)
    .await
    .map_err(failed("the custom domains' certificates"))?
    .into_iter()
    .map(|(domain, expires)| (normalize_domain(&domain), expires))
    .collect();
    // `CertificateOrderFailures.get`: one failed read reads none.
    let mut failed_orders: HashSet<String> = HashSet::new();
    if let Some(cache) = cache {
        for name in names {
            match cache
                .get(&format!("{ORDER_FAILURE_KEY_PREFIX}{name}"))
                .await
            {
                Ok(Some(value)) => {
                    let failure: Option<Value> = serde_json::from_str(&value).ok();
                    let error = failure
                        .as_ref()
                        .and_then(|failure| failure.get("error"))
                        .and_then(Value::as_str);
                    let failed_at = failure
                        .as_ref()
                        .and_then(|failure| failure.get("failedAt"))
                        .and_then(|at| js_date_of(Some(at)));
                    if error.is_some_and(|error| !error.is_empty()) && failed_at.is_some() {
                        failed_orders.insert(name.clone());
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!("Could not read the failed certificate orders: {error}");
                    failed_orders.clear();
                    break;
                }
            }
        }
    }
    Ok(names
        .iter()
        .map(|name| {
            (
                name.clone(),
                (expiries.get(name).copied(), failed_orders.contains(name)),
            )
        })
        .collect())
}

/// The free certificates of the domains that have one ordered (`attachCustomDomainCertificates`).
async fn attach_certificates(
    pool: &PgPool,
    settings: &SetupHealthSettings,
    domains: &mut [&mut Vec<DomainFact>],
) {
    let asked: Vec<String> = domains
        .iter()
        .flat_map(|list| list.iter())
        .filter(|domain| needs_lookup(domain))
        .map(|domain| normalize_domain(&domain.full_domain))
        .filter(|name| !name.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let any_asked = domains
        .iter()
        .flat_map(|list| list.iter())
        .any(needs_lookup);
    if !any_asked || !settings.issues_free_custom_domain_certificates {
        return;
    }
    let Some(states) = attempt(
        "the custom domains' certificates",
        async {
            certificate_states(pool, settings.cache.as_ref(), &asked)
                .await
                .map(Some)
        },
        None,
    )
    .await
    else {
        return;
    };
    for list in domains.iter_mut() {
        for domain in list.iter_mut().filter(|domain| needs_lookup(domain)) {
            let (expires_at, has_order_failed) = states
                .get(&normalize_domain(&domain.full_domain))
                .copied()
                .unwrap_or((None, false));
            domain.certificate = Some(DomainCertificateFact {
                expires_at,
                has_order_failed,
            });
        }
    }
}

// ============================================================================
// Owners, workspaces, telemetry, ingestion keys
// ============================================================================

async fn read_owners(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
) -> Result<OwnersFact, DomainError> {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: state.encryption_secret.clone(),
            ..PgServiceConfig::default()
        },
    );
    let owners = ou_db_pg::project_people::owners(&service, project)
        .await
        .map_err(|error| {
            DomainError::Internal(format!("Setup Health could not read the owners: {error}"))
        })?;
    let members: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "hasAcceptedInvitation" = true
             AND "userId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(failed("the project's members"))?;
    Ok(OwnersFact {
        owner_count: owners.len(),
        member_count: usize::try_from(members).unwrap_or(0),
    })
}

/// A workspace type as people read it (`getWorkspaceTypeDisplayName`).
fn workspace_name(workspace_type: &str) -> String {
    match workspace_type {
        "MicrosoftTeams" => "Microsoft Teams".to_string(),
        other => other.to_string(),
    }
}

async fn read_workspaces(pool: &PgPool, project: Uuid) -> Result<Vec<WorkspaceFact>, DomainError> {
    let tokens = sqlx::query(
        r#"SELECT "_id"::text AS "id", "workspaceType", "brokenSince", "brokenReason"
           FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the chat workspaces"))?;
    let mut connected: Vec<String> = Vec::new();
    for token in &tokens {
        if let Some(kind) = text(token, "workspaceType").filter(|kind| !kind.is_empty()) {
            if !connected.contains(&kind) {
                connected.push(kind);
            }
        }
    }
    if connected.is_empty() {
        return Ok(Vec::new());
    }
    let rules: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "workspaceType" FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the notification rules"))?;
    Ok(connected
        .into_iter()
        .map(|workspace_type| {
            let connections: Vec<&PgRow> = tokens
                .iter()
                .filter(|token| text(token, "workspaceType").as_deref() == Some(&workspace_type))
                .collect();
            let broken = connections
                .iter()
                .find(|token| moment(token, "brokenSince").is_some());
            let connection = broken.or(connections.first());
            WorkspaceFact {
                workspace_name: workspace_name(&workspace_type),
                rule_count: rules
                    .iter()
                    .filter(|rule| rule.as_deref() == Some(&workspace_type))
                    .count(),
                connection_id: connection
                    .map(|token| id(token, "id"))
                    .filter(|id| !id.is_empty()),
                broken_since: broken
                    .and_then(|token| moment(token, "brokenSince"))
                    .map(super::model::iso),
                broken_reason: broken
                    .and_then(|token| text(token, "brokenReason"))
                    .filter(|reason| !reason.is_empty()),
                workspace_type,
            }
        })
        .collect())
}

async fn read_broken_workspace_rules(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<WorkspaceRuleFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "workspaceType", "brokenSince", "brokenReason"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "brokenSince" IS NOT NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed(
        "the notification rules whose channel refused their posts",
    ))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let rule = id(row, "id");
            let since = moment(row, "brokenSince")?;
            let workspace_type = text(row, "workspaceType").filter(|kind| !kind.is_empty())?;
            if rule.is_empty() {
                return None;
            }
            Some(WorkspaceRuleFact {
                id: rule,
                name: text(row, "name").unwrap_or_default(),
                workspace_type,
                broken_since: super::model::iso(since),
                broken_reason: text(row, "brokenReason").filter(|reason| !reason.is_empty()),
            })
        })
        .collect())
}

async fn read_receives_telemetry(pool: &PgPool, project: Uuid) -> Result<bool, DomainError> {
    let milestones: Vec<&str> = TELEMETRY_MILESTONES.to_vec();
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ProjectMilestone"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "reachedAt" IS NOT NULL
             AND "milestone" = ANY($2))"#,
    )
    .bind(project)
    .bind(&milestones)
    .fetch_one(pool)
    .await
    .map_err(failed("the activation milestones"))
}

async fn read_ingestion_keys(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<IngestionKeyFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "createdAt", "lastUsedAt", "isEnabled", "expiresAt"
           FROM "TelemetryIngestionKey" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the ingestion keys"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| IngestionKeyFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            created_at: moment(row, "createdAt"),
            last_used_at: moment(row, "lastUsedAt"),
            is_disabled: flag(row, "isEnabled") == Some(false),
            expires_at: moment(row, "expiresAt"),
        })
        .collect())
}

// ============================================================================
// The fleet
// ============================================================================

async fn read_probes(pool: &PgPool, project: Uuid) -> Result<Vec<ProbeFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "connectionStatus", "reportedVersion", "lastAlive"
           FROM "Probe"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isGlobalProbe" = false
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the custom probes"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| ProbeFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            is_disconnected: text(row, "connectionStatus").as_deref() == Some("disconnected"),
            reported_version: text(row, "reportedVersion").filter(|value| !value.is_empty()),
            last_alive: moment(row, "lastAlive"),
        })
        .collect())
}

async fn read_runners(pool: &PgPool, project: Uuid) -> Result<Vec<RunnerFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "connectionStatus", "agentVersion"
           FROM "Runner"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isGlobalRunner" = false
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project runners"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| RunnerFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            is_disconnected: text(row, "connectionStatus").as_deref() == Some("disconnected"),
            agent_version: text(row, "agentVersion").filter(|value| !value.is_empty()),
        })
        .collect())
}

async fn read_collector_resources(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
) -> Result<Vec<CollectorResourceFact>, DomainError> {
    let (table, identifier, what) = match kind {
        RecordKind::KubernetesCluster => (
            "KubernetesCluster",
            "clusterIdentifier",
            "the Kubernetes clusters",
        ),
        RecordKind::DockerHost => ("DockerHost", "hostIdentifier", "the Docker hosts"),
        _ => ("Host", "hostIdentifier", "the hosts"),
    };
    let sql = format!(
        r#"SELECT "_id"::text AS "id", "name", "{identifier}" AS "identifier",
                  "otelCollectorStatus", "agentVersion", "isArchived"
           FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    Ok(rows
        .iter()
        .filter(|row| !flag(row, "isArchived").unwrap_or(false) && !id(row, "id").is_empty())
        .map(|row| CollectorResourceFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind,
            is_disconnected: text(row, "otelCollectorStatus").as_deref() == Some("disconnected"),
            agent_version: text(row, "agentVersion").filter(|value| !value.is_empty()),
            identifier: text(row, "identifier").filter(|value| !value.is_empty()),
        })
        .collect())
}

async fn read_connections(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
) -> Result<Vec<ConnectionFact>, DomainError> {
    let (table, error_column, what) = match kind {
        RecordKind::SecurityEventConnection => (
            "SecurityEventConnection",
            "lastError",
            "the security event connections",
        ),
        RecordKind::DataBiConnection => (
            "DataBiConnection",
            "lastSyncError",
            "the data BI connections",
        ),
        _ => ("CloudConnection", "lastError", "the cloud connections"),
    };
    let sql = format!(
        r#"SELECT "_id"::text AS "id", "name", "isEnabled", "{error_column}" AS "lastError"
           FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| ConnectionFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind,
            is_enabled: flag(row, "isEnabled") != Some(false),
            last_error: text(row, "lastError")
                .map(|error| error.trim().to_string())
                .filter(|error| !error.is_empty()),
        })
        .collect())
}

/// What reports into the project, of the products it uses (`readFleet`).
async fn read_fleet(
    pool: &PgPool,
    project: Uuid,
    settings: &SetupHealthSettings,
    active: Option<&HashSet<ProductKey>>,
) -> FleetFacts {
    let mut fleet = FleetFacts {
        server_version: settings
            .app_version
            .clone()
            .filter(|version| !version.is_empty()),
        host_collector_latest_version: Some(HOST_COLLECTOR_PINNED_VERSION.to_string()),
        ..FleetFacts::default()
    };
    let Some(active) = active else {
        return fleet;
    };
    let is = |product: ProductKey| active.contains(&product);
    if is(ProductKey::Monitors) || is(ProductKey::Network) {
        fleet.probes = attempt("the custom probes", read_probes(pool, project), Vec::new()).await;
    }
    if is(ProductKey::Runbooks) || is(ProductKey::Kubernetes) || is(ProductKey::Code) {
        fleet.runners = attempt(
            "the project runners",
            read_runners(pool, project),
            Vec::new(),
        )
        .await;
    }
    if is(ProductKey::Hosts) {
        let hosts = read_collector_resources(pool, project, RecordKind::Host);
        fleet
            .resources
            .extend(attempt("the hosts", hosts, Vec::new()).await);
    }
    if is(ProductKey::Kubernetes) {
        let clusters = read_collector_resources(pool, project, RecordKind::KubernetesCluster);
        fleet
            .resources
            .extend(attempt("the Kubernetes clusters", clusters, Vec::new()).await);
    }
    if is(ProductKey::Docker) {
        let hosts = read_collector_resources(pool, project, RecordKind::DockerHost);
        fleet
            .resources
            .extend(attempt("the Docker hosts", hosts, Vec::new()).await);
    }
    if is(ProductKey::Cloud) {
        let found = read_connections(pool, project, RecordKind::CloudConnection);
        fleet
            .connections
            .extend(attempt("the cloud connections", found, Vec::new()).await);
    }
    if is(ProductKey::SecurityEvents) {
        let found = read_connections(pool, project, RecordKind::SecurityEventConnection);
        fleet
            .connections
            .extend(attempt("the security event connections", found, Vec::new()).await);
    }
    if is(ProductKey::DataObservability) {
        let found = read_connections(pool, project, RecordKind::DataBiConnection);
        fleet
            .connections
            .extend(attempt("the data BI connections", found, Vec::new()).await);
    }
    fleet
}

// ============================================================================
// Dismissals
// ============================================================================

/// The findings somebody dismissed in the project (`readDismissals`).
pub async fn read_dismissals(pool: &PgPool, project: Uuid) -> Result<Vec<Dismissal>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT d."_id"::text AS "id", d."recommendationId", d."resourceType",
                  d."resourceId"::text AS "resourceId", d."dismissalReason", d."createdAt",
                  u."name" AS "byName", u."email" AS "byEmail"
           FROM "RecommendationDismissal" d
           LEFT JOIN "User" u ON u."_id" = d."createdByUserId" AND u."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
             AND d."recommendationType" = 'SetupHealth'
           ORDER BY d."createdAt" DESC, d."_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the dismissed findings"))?;
    Ok(rows
        .iter()
        .map(|row| Dismissal {
            id: id(row, "id"),
            recommendation_id: text(row, "recommendationId").unwrap_or_default(),
            resource_type: text(row, "resourceType").unwrap_or_default(),
            resource_id: id(row, "resourceId"),
            reason: text(row, "dismissalReason").unwrap_or_default(),
            dismissed_by_name: text(row, "byName")
                .filter(|name| !name.is_empty())
                .or_else(|| text(row, "byEmail"))
                .unwrap_or_default(),
            dismissed_at: moment(row, "createdAt").map(super::model::iso),
        })
        .collect())
}

// ============================================================================
// Every fact
// ============================================================================

/// Every fact of the project (`readFacts`), and what they leave out.
pub async fn read_facts(
    pool: &PgPool,
    state: &IncidentsDomainState,
    settings: &SetupHealthSettings,
    project: Uuid,
) -> Result<ReadFacts, DomainError> {
    let now = state.clock.now();
    let monitors = read_monitors(pool, project).await?;
    let policies = read_policies(pool, project).await?;
    let readiness = attempt(
        "on-call readiness",
        async { read_readiness(state, project, now).await.map(Some) },
        None,
    )
    .await;
    let chains = attempt(
        "the monitors' chains",
        read_chains(pool, state, settings, project, readiness.as_ref()),
        ProjectChains::default(),
    )
    .await;
    let chain_monitor_ids: HashSet<String> = if chains.leaves_out_resources {
        chains
            .chains
            .iter()
            .map(|chain| chain.monitor_id.clone())
            .collect()
    } else {
        HashSet::new()
    };
    let project_row = attempt("the project", read_project(pool, project), None).await;
    let active = read_active_products(pool, state, project, project_row.as_ref()).await;
    let is_active = |product: ProductKey| active.as_ref().is_some_and(|set| set.contains(&product));
    let mut status_page_domains = attempt(
        "the status page domains",
        read_domains(pool, project, DomainParent::StatusPage),
        Vec::new(),
    )
    .await;
    let mut dashboard_domains = if is_active(ProductKey::Dashboards) {
        attempt(
            "the dashboard domains",
            read_domains(pool, project, DomainParent::Dashboard),
            Vec::new(),
        )
        .await
    } else {
        Vec::new()
    };
    let mut form_domains = if is_active(ProductKey::Forms) {
        attempt(
            "the form domains",
            read_domains(pool, project, DomainParent::Form),
            Vec::new(),
        )
        .await
    } else {
        Vec::new()
    };
    attach_certificates(
        pool,
        settings,
        &mut [
            &mut status_page_domains,
            &mut dashboard_domains,
            &mut form_domains,
        ],
    )
    .await;
    let all_policy_ids: HashSet<String> = policies.iter().map(|policy| policy.id.clone()).collect();
    let policy_ids_run_by_rules = attempt(
        "the on-call rules",
        read_policy_ids_run_by_rules(pool, project),
        all_policy_ids,
    )
    .await;
    let schedules = attempt(
        "the on-call schedules",
        read_schedules(pool, state, project, &policies, now),
        Vec::new(),
    )
    .await;
    let balance = balance_fact(settings, project_row.as_ref());
    let server_can_send_email = read_server_can_send_email(
        pool,
        settings.is_billing_enabled,
        &settings.env,
        &state.encryption_secret,
    )
    .await;
    let project_senders = attempt(
        "the project's own Twilio configs and mail servers",
        read_project_senders(pool, project),
        Vec::new(),
    )
    .await;
    let status_pages = attempt(
        "the status pages",
        read_status_pages(pool, project),
        Vec::new(),
    )
    .await;
    let owners = attempt(
        "the owners",
        async { read_owners(pool, state, project).await.map(Some) },
        None,
    )
    .await;
    let workspaces = attempt(
        "the chat workspaces",
        read_workspaces(pool, project),
        Vec::new(),
    )
    .await;
    let broken_workspace_rules = attempt(
        "the notification rules whose channel refused their posts",
        read_broken_workspace_rules(pool, project),
        Vec::new(),
    )
    .await;
    let receives_telemetry = attempt(
        "the activation milestones",
        async { read_receives_telemetry(pool, project).await.map(Some) },
        None,
    )
    .await;
    let ingestion_keys = attempt(
        "the ingestion keys",
        read_ingestion_keys(pool, project),
        Vec::new(),
    )
    .await;
    let fleet = read_fleet(pool, project, settings, active.as_ref()).await;
    Ok(ReadFacts {
        facts: Facts {
            project_id: project.to_string(),
            now,
            policies,
            policy_ids_run_by_rules,
            channels: chains.chains.first().map(|chain| chain.channels.clone()),
            chains: chains.chains,
            responders: readiness
                .as_ref()
                .map(|summary| summary.people.iter().map(responder_fact).collect())
                .unwrap_or_default(),
            schedules,
            balance,
            server_can_send_email,
            project_senders,
            monitors: monitors.into_iter().map(|monitor| monitor.fact).collect(),
            status_pages,
            status_page_domains,
            dashboard_domains,
            form_domains,
            owners,
            workspaces,
            broken_workspace_rules,
            receives_telemetry,
            ingestion_keys,
            fleet: Some(fleet),
        },
        blockers: Blockers { chain_monitor_ids },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_host_monitor_watches_each_of_its_steps_hosts() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {"_type": "MonitorStep", "value": {"hostMonitor": {"hostIdentifier": "web-1", "resourceId": " a "}}},
                    {"_type": "MonitorStep", "value": {"hostMonitor": "not an object"}},
                    {"_type": "MonitorStep", "value": {"dockerMonitor": {"hostIdentifier": "x"}}}
                ]
            }
        });
        assert_eq!(
            monitor_watches(Some("Host"), Some(&steps)),
            vec![MonitorWatch {
                kind: RecordKind::Host,
                resource_id: "a".to_string(),
                identifier: "web-1".to_string(),
            }]
        );
        assert!(monitor_watches(Some("Website"), Some(&steps)).is_empty());
    }

    #[test]
    fn a_twilio_config_fails_for_what_it_is_used_for() {
        assert_eq!(
            twilio_failing(&["account"], Some("SMS only")),
            Some(TwilioFailing::Sms)
        );
        assert_eq!(
            twilio_failing(&["account"], Some("Calls only")),
            Some(TwilioFailing::Calls)
        );
        assert_eq!(
            twilio_failing(&["account"], None),
            Some(TwilioFailing::SmsAndCalls)
        );
        assert_eq!(
            twilio_failing(&["sms", "call"], None),
            Some(TwilioFailing::SmsAndCalls)
        );
        assert_eq!(twilio_failing(&["sms"], None), Some(TwilioFailing::Sms));
        assert_eq!(twilio_failing(&["call"], None), Some(TwilioFailing::Calls));
        assert_eq!(twilio_failing(&[], None), None);
    }

    #[test]
    fn a_senders_status_takes_its_earliest_failure_and_its_newest_words() {
        let health = json!({
            "sms": {"failingSince": "2026-12-01T00:00:00.000Z", "lastFailedAt": "2026-12-03T00:00:00.000Z", "lastFailure": " old ", "errorCode": 21211},
            "call": {"failingSince": "2026-12-02T00:00:00.000Z", "lastFailedAt": "2026-12-04T00:00:00.000Z", "lastFailure": "new", "errorCode": "  "},
            "account": {"lastSucceededAt": "2026-11-01T00:00:00.000Z"}
        });
        let status = sender_status(Some(&health), &["account", "sms", "call"]);
        assert_eq!(
            status
                .failing_since
                .map(super::super::model::iso)
                .as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        assert_eq!(status.last_failure.as_deref(), Some("new"));
        assert_eq!(status.error_code, None);
        assert_eq!(status.failing_parts, vec!["sms", "call"]);
    }

    #[test]
    fn a_notice_is_read_only_when_whole() {
        let notice = json!({
            "state": "renewal-failing",
            "reason": "The CA refused.",
            "stopsWorkingAt": "2026-12-20T00:00:00Z",
            "foundAt": "2026-12-10T00:00:00Z"
        });
        assert_eq!(
            certificate_notice(Some(&notice)),
            Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "The CA refused.".to_string(),
                stops_working_at: "2026-12-20T00:00:00.000Z".to_string(),
            })
        );
        let mut no_found_at = notice.clone();
        if let Some(object) = no_found_at.as_object_mut() {
            object.remove("foundAt");
        }
        assert_eq!(certificate_notice(Some(&no_found_at)), None);
        let uploaded = json!({"state": "uploaded-expires-soon", "reason": "", "stopsWorkingAt": "2026-12-20T00:00:00Z", "foundAt": "2026-12-10T00:00:00Z"});
        assert_eq!(certificate_notice(Some(&uploaded)), None);
    }

    #[test]
    fn hidden_products_are_those_a_member_chose_to_hide() {
        let chosen = json!({"hidden": ["dashboards", "nonsense"], "chosenBy": "member"});
        assert!(is_hidden(Some(&chosen), ProductKey::Dashboards));
        assert!(!is_hidden(Some(&chosen), ProductKey::Forms));
        let goals = json!({"hidden": ["dashboards"], "chosenBy": "goals"});
        assert!(!is_hidden(Some(&goals), ProductKey::Dashboards));
        assert!(!is_hidden(None, ProductKey::Dashboards));
    }

    #[test]
    fn the_email_fingerprint_is_nodes_hmac_of_the_saved_settings() {
        let mut columns: HashMap<&'static str, Option<String>> = HashMap::new();
        columns.insert("emailServerType", Some("Sendgrid".to_string()));
        columns.insert("sendgridApiKey", Some("key".to_string()));
        columns.insert("sendgridFromEmail", Some("a@b.c".to_string()));
        // The message Node signs: each part as its length, a colon and itself.
        let message = "26:server-sending-settings:v15:email8:Sendgrid3:key5:a@b.c0:";
        let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").ok();
        if let Some(mac) = mac.as_mut() {
            mac.update(message.as_bytes());
        }
        let expected: Option<String> = mac.map(|mac| hex::encode(mac.finalize().into_bytes()));
        assert_eq!(email_settings_fingerprint(&columns, "secret"), expected);
    }

    #[test]
    fn the_email_settings_in_use_are_the_variables_once_they_are_set() {
        let saved: HashMap<&'static str, Option<String>> = HashMap::from([
            ("emailServerType", Some("Sendgrid".to_string())),
            ("sendgridApiKey", Some("key".to_string())),
            ("sendgridFromEmail", Some("a@b.c".to_string())),
        ]);
        let unset = ServerEmailEnvironmentReading::default();
        assert_eq!(
            current_email_fingerprint(Some(&saved), &unset, "secret"),
            email_settings_fingerprint(&saved, "secret")
        );
        // No row is one that holds nothing: Custom SMTP, with the choices the senders take.
        assert_eq!(
            current_email_fingerprint(None, &unset, "secret"),
            email_settings_fingerprint(&HashMap::new(), "secret")
        );
        assert_eq!(
            describe_email_settings(Some(&HashMap::new())),
            [
                "email",
                "Custom SMTP",
                "SMTP",
                "",
                "",
                "false",
                "Username and Password",
                "",
                "",
                "Client Credentials",
                "",
                "",
                "",
                "",
                "",
                ""
            ]
        );

        let smtp = read_email_environment(&EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_FROM_EMAIL", " Alerts@Example.com "),
            ("GLOBAL_EMAIL_FROM_NAME", "Alerts"),
            ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
            ("GLOBAL_EMAIL_SMTP_PORT", "587"),
            ("GLOBAL_EMAIL_SMTP_REQUIRE_TLS", "TRUE"),
            ("GLOBAL_EMAIL_SMTP_USERNAME", "mailer"),
            ("GLOBAL_EMAIL_SMTP_PASSWORD", "pa ss"),
            ("GLOBAL_EMAIL_SENDGRID_API_KEY", "ignored"),
        ]));
        assert!(smtp.is_usable(), "{:?}", smtp.problems);
        let described =
            describe_email_settings(smtp.settings.as_ref().map(environment_columns).as_ref());
        assert_eq!(
            described,
            [
                "email",
                "Custom SMTP",
                "SMTP",
                "smtp.example.com",
                "587",
                "true",
                "Username and Password",
                "mailer",
                "pa ss",
                "Client Credentials",
                "",
                "",
                "",
                "",
                "alerts@example.com",
                "Alerts"
            ]
        );
        assert_eq!(
            current_email_fingerprint(Some(&saved), &smtp, "secret"),
            settings_fingerprint(&described, "secret")
        );

        // Variables with something wrong send nothing, whatever is saved.
        let broken = read_email_environment(&EnvSource::from_pairs([(
            "GLOBAL_EMAIL_SERVER_TYPE",
            "resend",
        )]));
        assert!(broken.is_set && !broken.is_usable());
        let nothing = settings_fingerprint(
            &["email".to_string(), "sends-nothing".to_string()],
            "secret",
        );
        assert_eq!(
            current_email_fingerprint(Some(&saved), &broken, "secret"),
            nothing
        );
        let unknown_type = read_email_environment(&EnvSource::from_pairs([(
            "GLOBAL_EMAIL_SERVER_TYPE",
            "carrier-pigeon",
        )]));
        assert_eq!(
            current_email_fingerprint(Some(&saved), &unknown_type, "secret"),
            nothing
        );
    }

    #[test]
    fn javascript_slices_count_utf16_units() {
        assert_eq!(js_slice("abc", 2), "ab");
        assert_eq!(js_slice("a😀b", 2), "a");
        assert_eq!(js_slice("a😀b", 3), "a😀");
    }
}
