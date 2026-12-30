//! `TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics`, every
//! five minutes: every telemetry ingestion budget counted today, as metrics
//! (Node's `TelemetryIngestionBudgetMetrics`), so a budget running out can
//! page someone instead of only turning a meter red on the Usage page; and
//! the Project Owners told, once a day for each budget, when it crosses the
//! warning threshold and when it is used up.
//!
//! The budgets are the scopes the ingest gate counted on the budget day: the
//! members of `telemetry:budget:active:<day>`, each the project, one of its
//! ingestion keys, teams or labels, or the project's total across every
//! signal, and a signal. For each, the sweep reads the day's counters and
//! posts the `oneuptime.telemetry.budget.*` gauges ordinary Metrics monitors
//! alert on:
//!
//! - keyed to the project (`Unknown`), the scope in its attributes;
//! - nothing for a zero, and nothing - never 0 - for a counter that cannot
//!   be read.

use crate::telemetry_ingestion_budget::{
    budget_columns_sql, percent_used, read_day_counters, read_project_overrides,
    read_stored_settings, resolve, resolve_team_label, resolve_total, source, tighter,
    try_read_instance_settings, BudgetScope, BudgetSignal, DayCounters, InstanceSettings, Limit,
    ProjectOverrides, ScopeLimits, StoredSettings,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, CacheScript, CacheStructures, ScriptAnswer};
use ou_config::js;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::owed_notices::OwedNotice;
use ou_notifications::email_templates::SafeHtml;
use ou_notifications::handlebars::js_number_to_string;
use ou_runtime::job_failures::one_failed;
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use ou_telemetry::{
    budget_active_set_key, budget_day_key, compute_budget_day, BudgetDay, BUDGET_TOTAL_SIGNAL_SLUG,
};
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::owed_notices::{register_notice, Notice as NoticeToTell, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The job's name (`PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS_JOB_NAME`).
pub const PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS: &str =
    "TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics";

/// Scopes per page (`TELEMETRY_INGESTION_BUDGET_SWEEP_PAGE_SIZE`).
pub const SWEEP_PAGE_SIZE: usize = 500;

/// Pages failing in a row that end a sweep: the database or ClickHouse is
/// down for everyone (`TELEMETRY_INGESTION_BUDGET_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES`).
pub const SWEEP_MAX_CONSECUTIVE_FAILED_PAGES: u32 = 3;

/// How long a sweep may go on: before the next tick (`SWEEP_DEADLINE_SECONDS`).
pub const SWEEP_DEADLINE_SECONDS: i64 = 210;

/// The days the series are kept when the instance says nothing
/// (`GlobalConfig.monitorMetricRetentionInDays`'s default).
const DEFAULT_RETENTION_DAYS: i64 = 30;

/// The Usage page, under a project's Dashboard
/// (`TELEMETRY_INGESTION_BUDGET_USAGE_PAGE_PATH`).
pub const USAGE_PAGE_PATH: &str = "settings/usage-history";

/// Where the budgets are shown (`TELEMETRY_INGESTION_BUDGET_PROJECT_LOCATION`).
pub const PROJECT_LOCATION: &str = "Project Settings > Telemetry & APM > Usage";

/// The minutes between two points (`TELEMETRY_INGESTION_BUDGET_METRIC_INTERVAL_MINUTES`).
const INTERVAL_MINUTES: u32 = 5;

/// GiB, as budgets are set in.
const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Claims a notice, once: only on a day hash the gate made
/// (`CLAIM_NOTICE_SCRIPT`).
static CLAIM_NOTICE: CacheScript = CacheScript::new(
    "
if redis.call('EXISTS', KEYS[1]) == 0 then
  return 0
end
return redis.call('HSETNX', KEYS[1], ARGV[1], ARGV[2])
",
    |own, input| {
        let day = input.key(1);
        let is_first = own.exists(day) && own.hsetnx(day, input.arg(1), input.arg(2))?;
        Ok(ScriptAnswer::Integer(i64::from(is_first)))
    },
);

/// The series (`TelemetryIngestionBudgetMetricType`).
pub mod metric {
    /// Bytes counted against the daily budget since the budget day started.
    pub const USED_BYTES: &str = "oneuptime.telemetry.budget.used.bytes";
    /// Those bytes as a percent of the daily budget.
    pub const USED_PERCENT: &str = "oneuptime.telemetry.budget.used.percent";
    /// Bytes refused or dropped once the budget was used up.
    pub const DROPPED_BYTES: &str = "oneuptime.telemetry.budget.dropped.bytes";
    /// Requests refused for the rate limit.
    pub const THROTTLED_REQUESTS: &str = "oneuptime.telemetry.budget.throttled.requests";
}

/// A series' description, as the metric catalog shows it (`getDescription`).
pub fn metric_description(name: &str) -> String {
    let every_interval = format!("Written every {INTERVAL_MINUTES} minutes while a budget or rate limit is set and the figure is above zero");
    let per_scope = "one series per signal and scope (the project, an ingestion key, a team or a label): filter on the signal and scope attributes";
    match name {
        metric::USED_BYTES => format!("Telemetry bytes counted against the daily ingestion budget since the budget day started, at the size they are stored in. {every_interval}, {per_scope}."),
        metric::USED_PERCENT => format!("The bytes counted today as a percent of the daily ingestion budget, rounded down to 0.01. At 100 or more, the signal is refused until the budget resets. {every_interval}, {per_scope}."),
        metric::DROPPED_BYTES => format!("Telemetry bytes refused or dropped since the budget day started because the daily ingestion budget was used up. {every_interval}, {per_scope}."),
        _ => format!("Requests refused since the budget day started because they came faster than the per-second ingestion rate limit allows. Their senders retry them. {every_interval}, {per_scope}."),
    }
}

/// A series' unit (`getUnit`).
pub fn metric_unit(name: &str) -> &'static str {
    match name {
        metric::USED_BYTES | metric::DROPPED_BYTES => "By",
        metric::USED_PERCENT => "%",
        _ => "{request}",
    }
}

// ============================================================================
// The scopes counted today
// ============================================================================

/// A scope the gate counted on the budget day
/// (`TelemetryIngestionBudgetActiveMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMember {
    /// Whose project.
    pub project_id: String,
    /// Whose budget.
    pub scope: BudgetScope,
    /// The project's, the key's, the team's or the label's id.
    pub scope_id: String,
    /// The signal's slug, or `total`.
    pub signal_slug: String,
}

/// A member of the day's set, as the gate writes it
/// (`parseActiveMember`): `<project>|<scope>|<scopeId>|<signal>`.
pub fn parse_active_member(member: &str) -> Option<ActiveMember> {
    let parts: Vec<&str> = member.split('|').collect();
    let [project_id, scope, scope_id, signal_slug] = parts.as_slice() else {
        return None;
    };
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some(ActiveMember {
        project_id: (*project_id).to_string(),
        scope: BudgetScope::parse(scope)?,
        scope_id: (*scope_id).to_string(),
        signal_slug: (*signal_slug).to_string(),
    })
}

/// The scopes counted on the budget day, each once; none when the cache
/// cannot be read (`listActiveMembers`).
async fn list_active_members(cache: &dyn CacheBackend, day_id: &str) -> Option<Vec<ActiveMember>> {
    match cache.set_members(&budget_active_set_key(day_id)).await {
        Ok(members) => Some(
            members
                .iter()
                .filter_map(|member| parse_active_member(member))
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(%error, "TelemetryIngestionBudgetCounter: could not list the scopes counted on budget day {day_id}");
            one_failed("active budget scopes", &error);
            None
        }
    }
}

/// Claims a notice of a day hash: true only for the first claim of the day,
/// and never on a hash the gate did not make (`claimNotice`).
async fn claim_notice(cache: &dyn CacheBackend, day_key: &str, field: &str, now_ms: i64) -> bool {
    let claimed = cache
        .run_script(
            &CLAIM_NOTICE,
            vec![day_key.to_string()],
            vec![field.to_string(), now_ms.to_string()],
        )
        .await;
    match claimed {
        Ok(claimed) => claimed.as_i64() == Some(1),
        Err(error) => {
            tracing::warn!(%error, "TelemetryIngestionBudgetCounter: could not claim a budget notice");
            false
        }
    }
}

// ============================================================================
// Resolving each scope's limits
// ============================================================================

/// A scope, with the limits in force for it (`TelemetryIngestionBudgetSweepScope`).
#[derive(Debug, Clone, PartialEq)]
pub struct SweepScope {
    /// The member it was counted as.
    pub member: ActiveMember,
    /// Its signal; none for the project's total.
    pub signal: Option<BudgetSignal>,
    /// The project's total across every signal.
    pub is_total: bool,
    /// Its limits.
    pub limits: ScopeLimits,
    /// The key's name, for a key's scope.
    pub ingestion_key_name: Option<String>,
    /// The team's or the label's name, for theirs.
    pub team_or_label_name: Option<String>,
}

/// Something with a name and budgets: a key, a team or a label.
#[derive(Debug, Clone)]
struct Budgeted {
    name: String,
    budgets: StoredSettings,
}

/// The keys of `ids`, by id (`TelemetryIngestionKeyService.findBy`).
async fn read_keys(pool: &PgPool, ids: &[Uuid]) -> Result<HashMap<String, Budgeted>, sqlx::Error> {
    let mut keys = HashMap::new();
    if ids.is_empty() {
        return Ok(keys);
    }
    let sql = format!(
        r#"SELECT "_id"::text AS "_id", "name", {budgets} FROM "TelemetryIngestionKey" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        budgets = budget_columns_sql("", &BudgetSignal::ALL, true)
    );
    for row in sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await?
    {
        let Some(id) = row.try_get::<Option<String>, _>("_id").ok().flatten() else {
            continue;
        };
        keys.insert(
            id,
            Budgeted {
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                budgets: read_stored_settings(&row),
            },
        );
    }
    Ok(keys)
}

/// The team and label budgets of the projects of `members`' teams and
/// labels, by `<project>|<scope>|<id>` (`readTeamAndLabelBudgets`).
async fn read_team_and_label_budgets(
    pool: &PgPool,
    members: &[ActiveMember],
) -> Result<HashMap<String, Budgeted>, sqlx::Error> {
    let mut owners = HashMap::new();
    let project_ids: Vec<Uuid> = members
        .iter()
        .filter(|member| matches!(member.scope, BudgetScope::Team | BudgetScope::Label))
        .filter_map(|member| Uuid::parse_str(&member.project_id).ok())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if project_ids.is_empty() {
        return Ok(owners);
    }
    let sql = format!(
        r#"SELECT b."projectId"::text AS "projectId", b."teamId"::text AS "teamId", b."labelId"::text AS "labelId", t."name" AS "teamName", l."name" AS "labelName", {budgets} FROM "TelemetryIngestionTeamLabelBudget" b LEFT JOIN "Team" t ON t."_id" = b."teamId" AND t."deletedAt" IS NULL LEFT JOIN "Label" l ON l."_id" = b."labelId" AND l."deletedAt" IS NULL WHERE b."projectId" = ANY($1) AND b."deletedAt" IS NULL"#,
        budgets = budget_columns_sql("b.", &BudgetSignal::TEAM_LABEL, false)
    );
    for row in sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&project_ids)
        .fetch_all(pool)
        .await?
    {
        let text = |column: &str| -> Option<String> {
            row.try_get::<Option<String>, _>(column).ok().flatten()
        };
        let Some(project_id) = text("projectId") else {
            continue;
        };
        let budgets = read_stored_settings(&row);
        if let Some(team_id) = text("teamId") {
            owners.insert(
                format!("{project_id}|{}|{team_id}", BudgetScope::Team.as_str()),
                Budgeted {
                    name: text("teamName").unwrap_or_default(),
                    budgets,
                },
            );
        } else if let Some(label_id) = text("labelId") {
            owners.insert(
                format!("{project_id}|{}|{label_id}", BudgetScope::Label.as_str()),
                Budgeted {
                    name: text("labelName").unwrap_or_default(),
                    budgets,
                },
            );
        }
    }
    Ok(owners)
}

const NO_LIMIT: Limit = Limit {
    bytes: None,
    source: None,
};

/// Each member's limits in force; a member whose signal, key, team or
/// label is gone is left out (`resolveScopes`). A project's overrides are
/// read once a sweep.
async fn resolve_scopes(
    pool: &PgPool,
    members: &[ActiveMember],
    instance: &InstanceSettings,
    overrides: &mut HashMap<Uuid, Option<ProjectOverrides>>,
) -> Result<Vec<SweepScope>, sqlx::Error> {
    let key_ids: Vec<Uuid> = members
        .iter()
        .filter(|member| member.scope == BudgetScope::IngestionKey)
        .filter_map(|member| Uuid::parse_str(&member.scope_id).ok())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let teams_and_labels = read_team_and_label_budgets(pool, members).await?;
    let keys = read_keys(pool, &key_ids).await?;

    let mut scopes = Vec::new();
    for member in members {
        let Ok(project_id) = Uuid::parse_str(&member.project_id) else {
            continue;
        };
        if let Entry::Vacant(entry) = overrides.entry(project_id) {
            entry.insert(read_project_overrides(pool, project_id).await);
        }
        let project = overrides.get(&project_id).and_then(Option::as_ref);

        if member.signal_slug == BUDGET_TOTAL_SIGNAL_SLUG && member.scope == BudgetScope::Project {
            scopes.push(SweepScope {
                member: member.clone(),
                signal: None,
                is_total: true,
                limits: resolve_total(
                    Some(instance.total),
                    project.and_then(|project| project.total),
                ),
                ingestion_key_name: None,
                team_or_label_name: None,
            });
            continue;
        }

        let Some(signal) = BudgetSignal::from_slug(&member.signal_slug) else {
            continue;
        };
        let is_key = member.scope == BudgetScope::IngestionKey;
        let key = if is_key {
            keys.get(&member.scope_id)
        } else {
            None
        };
        if is_key && key.is_none() {
            continue;
        }

        if matches!(member.scope, BudgetScope::Team | BudgetScope::Label) {
            let Some(owner) = teams_and_labels.get(&format!(
                "{}|{}|{}",
                member.project_id,
                member.scope.as_str(),
                member.scope_id
            )) else {
                continue;
            };
            let project_resolved = resolve(signal, instance, project, None);
            scopes.push(SweepScope {
                member: member.clone(),
                signal: Some(signal),
                is_total: false,
                limits: ScopeLimits {
                    daily_budget: resolve_team_label(
                        member.scope,
                        owner.budgets.get(signal).daily_budget_in_gb,
                        tighter(
                            project_resolved.project.daily_budget,
                            project_resolved.project_total.daily_budget,
                        ),
                    ),
                    rate_limit: NO_LIMIT,
                },
                ingestion_key_name: None,
                team_or_label_name: Some(owner.name.clone()),
            });
            continue;
        }

        let resolved = resolve(signal, instance, project, key.map(|key| &key.budgets));
        let limits = if is_key {
            resolved.ingestion_key
        } else {
            Some(resolved.project)
        };
        scopes.push(SweepScope {
            member: member.clone(),
            signal: Some(signal),
            is_total: false,
            limits: limits.unwrap_or(ScopeLimits {
                daily_budget: NO_LIMIT,
                rate_limit: NO_LIMIT,
            }),
            ingestion_key_name: key.map(|key| key.name.clone()),
            team_or_label_name: None,
        });
    }
    Ok(scopes)
}

// ============================================================================
// The rows
// ============================================================================

/// An instant as ClickHouse's `DateTime` reads it (`toClickhouseDateTime`).
fn clickhouse_date_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A gauge of a budget, as Node writes it (`buildMetricRow`): keyed to the
/// project, as `Unknown`.
pub fn budget_metric_row(
    project_id: &str,
    name: &str,
    value: f64,
    attributes: &Map<String, Value>,
    ingestion: DateTime<Utc>,
    retention: DateTime<Utc>,
) -> Value {
    let at = clickhouse_date_time(ingestion);
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at,
        "projectId": project_id,
        "primaryEntityId": project_id,
        "primaryEntityType": "Unknown",
        "name": name,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": at,
        "startTime": null,
        "timeUnixNano": (i128::from(ingestion.timestamp_millis()) * 1_000_000).to_string(),
        "startTimeUnixNano": null,
        "attributes": attributes,
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": value,
        "retentionDate": clickhouse_date_time(retention),
    })
}

/// A scope's rows (`buildScopeRows`): what it used, as a percent of its
/// daily budget, dropped and throttled - each only above zero.
pub fn scope_rows(
    scope: &SweepScope,
    counters: &DayCounters,
    ingestion: DateTime<Utc>,
    retention: DateTime<Utc>,
) -> Vec<Value> {
    let member = &scope.member;
    let mut attributes = Map::new();
    attributes.insert("projectId".to_string(), json!(member.project_id));
    attributes.insert("signal".to_string(), json!(member.signal_slug));
    attributes.insert("scope".to_string(), json!(member.scope.as_str()));
    if member.scope == BudgetScope::IngestionKey {
        attributes.insert("ingestionKeyId".to_string(), json!(member.scope_id));
        if let Some(name) = scope
            .ingestion_key_name
            .as_deref()
            .filter(|name| !js::trim(name).is_empty())
        {
            attributes.insert("ingestionKeyName".to_string(), json!(name));
        }
    }
    let is_team = member.scope == BudgetScope::Team;
    if is_team || member.scope == BudgetScope::Label {
        let (id, name) = if is_team {
            ("teamId", "teamName")
        } else {
            ("labelId", "labelName")
        };
        attributes.insert(id.to_string(), json!(member.scope_id));
        if let Some(owner) = scope
            .team_or_label_name
            .as_deref()
            .filter(|owner| !js::trim(owner).is_empty())
        {
            attributes.insert(name.to_string(), json!(owner));
        }
    }

    let mut rows = Vec::new();
    let mut push = |name: &str, value: Option<f64>| {
        let Some(value) = value.filter(|value| value.is_finite() && *value > 0.0) else {
            return;
        };
        rows.push(budget_metric_row(
            &member.project_id,
            name,
            value,
            &attributes,
            ingestion,
            retention,
        ));
    };
    let used = counters.used_bytes.max(0.0);
    push(metric::USED_BYTES, Some(used));
    if used > 0.0 {
        push(
            metric::USED_PERCENT,
            percent_used(Some(used), scope.limits.daily_budget.bytes),
        );
    }
    push(metric::DROPPED_BYTES, Some(counters.dropped_bytes));
    push(
        metric::THROTTLED_REQUESTS,
        Some(counters.throttled_requests),
    );
    rows
}

// ============================================================================
// The owners' notices
// ============================================================================

/// Which notice (`TelemetryIngestionBudgetNoticeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeKind {
    /// The warning threshold was crossed.
    Warning,
    /// The budget is used up.
    Exhausted,
}

impl NoticeKind {
    /// The day hash's field that says it was sent (`NOTICE_FIELDS`).
    const fn field(self) -> &'static str {
        match self {
            Self::Warning => "warningNoticeAt",
            Self::Exhausted => "exhaustedNoticeAt",
        }
    }
}

/// An email's subject and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Its subject.
    pub subject: String,
    /// Its body, HTML.
    pub html: SafeHtml,
    /// Plain-text paragraphs before the closing links, kept for [`BudgetNotice`].
    paragraphs: Vec<String>,
}

/// Digits with a comma between each three, as `en-US` writes them.
fn group_thousands(digits: &str) -> String {
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// A number for a sentence: whole when it is, else at most three decimals,
/// or three significant digits below one (`formatAmount`).
pub fn format_amount(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 {
        return group_thousands(&format!("{value:.0}"));
    }
    if value >= 1.0 {
        let rounded = (value * 1000.0).round() / 1000.0;
        let text = format!("{rounded:.3}");
        let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
        let fraction = fraction.trim_end_matches('0');
        let whole = group_thousands(whole);
        return if fraction.is_empty() {
            whole
        } else {
            format!("{whole}.{fraction}")
        };
    }
    let precise: f64 = format!("{value:.2e}").parse().unwrap_or(0.0);
    js_number_to_string(precise)
}

/// A number of GB for a sentence (`formatTelemetryIngestionBudgetGB`).
pub fn format_gb(bytes: f64) -> String {
    format!("{}\u{00A0}GB", format_amount(bytes / BYTES_PER_GB))
}

/// When a budget resets, for a sentence (`formatTelemetryIngestionBudgetResetsAt`).
pub fn format_resets_at(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// A word with its first letter upper case.
fn capitalized(words: &str) -> String {
    let mut characters = words.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

/// The last two paragraphs every notice ends with: where to look, and how
/// often it is sent.
fn closing_paragraphs(link: Option<&str>) -> [SafeHtml; 2] {
    [
        link.map_or_else(
            || SafeHtml::new().text(&format!("See today's budgets under {PROJECT_LOCATION}.")),
            |link| {
                SafeHtml::new()
                    .text(&format!("See today's budgets under {PROJECT_LOCATION}:"))
                    .lit(" <br/> ")
                    .link(link, link)
            },
        ),
        SafeHtml::new().text("Project Owners get this email once a day for each budget: when it crosses the warning threshold, and when it is used up."),
    ]
}

/// Builds the HTML body of a budget notice from its plain-text paragraphs and optional Usage page
/// link.
fn budget_html(paragraphs: &[&str], link: Option<&str>) -> SafeHtml {
    let [look, how_often] = closing_paragraphs(link);
    let mut parts: Vec<SafeHtml> = paragraphs
        .iter()
        .map(|paragraph| SafeHtml::new().text(paragraph))
        .collect();
    parts.push(look);
    parts.push(how_often);
    SafeHtml::join(&parts, " <br/> <br/> ")
}

/// What a notice says of a day's use.
struct NoticeFacts<'a> {
    kind: NoticeKind,
    project_name: &'a str,
    budget: String,
    resets_at: String,
    percent: i64,
    warning_percent: String,
}

/// The notice a scope's Project Owners are sent, or none without a daily
/// budget (`getNotice`).
pub fn notice(
    kind: NoticeKind,
    project_name: Option<&str>,
    scope: &SweepScope,
    counters: &DayCounters,
    warning_percent: f64,
    resets_at: DateTime<Utc>,
    link: Option<&str>,
) -> Option<Notice> {
    let (subject, paragraphs) = notice_parts(
        kind,
        project_name,
        scope,
        counters,
        warning_percent,
        resets_at,
    )?;
    let refs: Vec<&str> = paragraphs.iter().map(String::as_str).collect();
    Some(Notice {
        subject,
        html: budget_html(&refs, link),
        paragraphs,
    })
}

/// Subject and plain-text paragraphs of a budget notice before closing paragraphs and HTML
/// formatting.
fn notice_parts(
    kind: NoticeKind,
    project_name: Option<&str>,
    scope: &SweepScope,
    counters: &DayCounters,
    warning_percent: f64,
    resets_at: DateTime<Utc>,
) -> Option<(String, Vec<String>)> {
    let daily_budget_bytes = scope.limits.daily_budget.bytes?;
    let project_name = project_name
        .map(js::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("your project");
    let facts = NoticeFacts {
        kind,
        project_name,
        budget: format_gb(daily_budget_bytes),
        resets_at: format_resets_at(resets_at),
        // A finite percent, floored, as a sentence shows it.
        percent: percent_used(Some(counters.used_bytes), Some(daily_budget_bytes))
            .unwrap_or(0.0)
            .floor() as i64,
        warning_percent: js_number_to_string(warning_percent),
    };
    let Some(signal) = scope.signal.filter(|_| !scope.is_total) else {
        return Some(total_notice_parts(&facts));
    };
    if matches!(scope.member.scope, BudgetScope::Team | BudgetScope::Label) {
        return Some(team_label_notice_parts(&facts, signal, scope));
    }

    let words = signal.words();
    let is_key = scope.member.scope == BudgetScope::IngestionKey;
    let is_project_share = scope.limits.daily_budget.source == Some(source::PROJECT_SHARE);
    let key_name = scope
        .ingestion_key_name
        .as_deref()
        .map(js::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&scope.member.scope_id);
    let NoticeFacts {
        project_name,
        budget,
        resets_at,
        percent,
        warning_percent,
        ..
    } = &facts;
    let whose = if is_key {
        format!("The ingestion key \"{key_name}\" of {project_name}")
    } else {
        (*project_name).to_string()
    };
    let for_key = if is_key {
        format!(" for ingestion key \"{key_name}\"")
    } else {
        String::new()
    };
    let is_exhausted = kind == NoticeKind::Exhausted;
    let subject = if is_exhausted {
        format!(
            "{} ingestion budget used up{for_key} in {project_name}",
            capitalized(words)
        )
    } else {
        format!(
            "{} ingestion budget {percent}% used{for_key} in {project_name}",
            capitalized(words)
        )
    };
    let opening = if is_exhausted {
        format!(
            "{whose} has used up its daily {words} ingestion budget of {budget}. OneUptime is not storing {words} {} until the budget resets at {resets_at}. Senders are told why and do not retry.",
            if is_key { "sent with this key" } else { "from this project" }
        )
    } else {
        format!(
            "{whose} has used {percent}% of its daily {words} ingestion budget of {budget} (the warning is at {warning_percent}%). Once it is used up, {words} {} refused until the budget resets at {resets_at}.",
            if is_key { "sent with this key are" } else { "from this project are" }
        )
    };
    let who_can_change = if is_key {
        "Anyone who can edit the ingestion key can change its budget, up to the project's own."
    } else if is_project_share {
        "Project Owners and Project Admins can change this signal's budget on the Usage page, up to the project's limit. Find what is sending the most on the Usage page, and send less of it: drop filters do not help here, as they remove telemetry after it is counted."
    } else {
        "Only the instance admin can change the project's budget. Find what is sending the most on the Usage page, and send less of it: drop filters do not help here, as they remove telemetry after it is counted."
    };
    Some((subject, vec![opening, who_can_change.to_string()]))
}

/// The notice of the project's total across every signal (`getTotalNotice`).
fn total_notice_parts(facts: &NoticeFacts<'_>) -> (String, Vec<String>) {
    let NoticeFacts {
        kind,
        project_name,
        budget,
        resets_at,
        percent,
        warning_percent,
        ..
    } = facts;
    let is_exhausted = *kind == NoticeKind::Exhausted;
    let subject = if is_exhausted {
        format!("Total ingestion budget used up in {project_name}")
    } else {
        format!("Total ingestion budget {percent}% used in {project_name}")
    };
    let opening = if is_exhausted {
        format!("{project_name} has used up its total daily ingestion budget of {budget}. OneUptime is not storing telemetry from this project until the budget resets at {resets_at}. Senders are told why and do not retry.")
    } else {
        format!("{project_name} has used {percent}% of its total daily ingestion budget of {budget} (the warning is at {warning_percent}%). Once it is used up, telemetry from this project is refused until the budget resets at {resets_at}.")
    };
    (
        subject,
        vec![
            opening,
            "Only the instance admin can change the project's total budget. Project Owners and Project Admins can split it by signal on the Usage page so one noisy signal cannot use up the rest. Find what is sending the most on the Usage page, and send less of it: drop filters do not help here, as they remove telemetry after it is counted.".to_string(),
        ],
    )
}

/// The notice of a team's or a label's budget (`getTeamLabelNotice`).
fn team_label_notice_parts(
    facts: &NoticeFacts<'_>,
    signal: BudgetSignal,
    scope: &SweepScope,
) -> (String, Vec<String>) {
    let NoticeFacts {
        kind,
        project_name,
        budget,
        resets_at,
        percent,
        warning_percent,
        ..
    } = facts;
    let words = signal.words();
    let is_team = scope.member.scope == BudgetScope::Team;
    let name = scope
        .team_or_label_name
        .as_deref()
        .map(js::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&scope.member.scope_id);
    let (whose, of, services, its) = if is_team {
        (
            format!("The team \"{name}\" in {project_name}"),
            format!("for the team \"{name}\""),
            "the services, hosts and other resources the team owns",
            "its",
        )
    } else {
        (
            format!("The services, hosts and other resources with the label \"{name}\" in {project_name}"),
            format!("for the label \"{name}\""),
            "the services, hosts and other resources with the label",
            "their",
        )
    };
    let is_exhausted = *kind == NoticeKind::Exhausted;
    let subject = if is_exhausted {
        format!(
            "{} ingestion budget used up {of} in {project_name}",
            capitalized(words)
        )
    } else {
        format!(
            "{} ingestion budget {percent}% used {of} in {project_name}",
            capitalized(words)
        )
    };
    let opening = if is_exhausted {
        format!("{whose} used up {its} daily {words} ingestion budget of {budget}. OneUptime is dropping {words} from {services} until the budget resets at {resets_at}. Their senders are not told, and the rest of the project keeps sending.")
    } else {
        format!("{whose} used {percent}% of {its} daily {words} ingestion budget of {budget} (the warning is at {warning_percent}%). Once it is used up, {words} from {services} are dropped until the budget resets at {resets_at}.")
    };
    (
        subject,
        vec![
            opening,
            "Project Owners and Project Admins can change the budget, up to the project's own."
                .to_string(),
        ],
    )
}

/// The Usage page of a project, or none when this server has no host to
/// link to (`getUsagePageLink`).
fn usage_page_link(deps: &ExecutorDeps, project_id: &str) -> Option<String> {
    let host = deps.env.get_non_empty("HOST")?;
    let host = host.trim().trim_end_matches('/');
    if host.is_empty() {
        return None;
    }
    let protocol = deps.env.http_protocol();
    Some(format!(
        "{protocol}://{host}/dashboard/{project_id}/{USAGE_PAGE_PATH}"
    ))
}

/// What a project's owners are owed of one budget and day, until each of them has the email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BudgetNotice {
    project_id: Uuid,
    kind: NoticeKind,
    /// The budget's day hash.
    day_key: String,
    /// When the budget starts anew, and the notice is over.
    resets_at: DateTime<Utc>,
    subject: String,
    /// Plain-text paragraphs of the notice, followed by the optional Usage page link.
    #[serde(default)]
    paragraphs: Vec<String>,
    #[serde(default)]
    link: Option<String>,
    /// Legacy fallback for notices written before `paragraphs` was stored.
    #[serde(default)]
    html: String,
}

impl BudgetNotice {
    /// The notice, one of its kind for each budget and day.
    fn of_the_day(&self) -> OwedNotice {
        self.owed(format!("{}:{}", self.day_key, self.kind.field()))
    }

    /// Whether the budget is used up by now, which its owners are told by itself.
    async fn is_used_up(&self, deps: &ExecutorDeps) -> bool {
        let key = std::slice::from_ref(&self.day_key);
        let counters = read_day_counters(Some(deps.cache.as_ref()), key).await;
        counters.is_some_and(|read| read.iter().any(|day| day.exhausted_at.is_some()))
    }
}

#[async_trait]
impl NoticeToTell for BudgetNotice {
    const JOB: &'static str = "TelemetryIngestionBudget:TellProjectOwners";
    const DOMAIN: JobDomain = JobDomain::Telemetry;

    /// Emails the Project Owners while the budget's day goes on, and a warning only until the
    /// budget is used up.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let is_over = Utc::now() >= self.resets_at
            || (self.kind == NoticeKind::Warning && self.is_used_up(deps).await);
        if is_over {
            return Ok(());
        }
        let html = if self.paragraphs.is_empty() {
            SafeHtml::new().lines(&self.html)
        } else {
            let refs: Vec<&str> = self.paragraphs.iter().map(String::as_str).collect();
            budget_html(&refs, self.link.as_deref())
        };
        telling
            .email_project_owners(self.project_id, &self.subject, &html)
            .await
    }
}

// ============================================================================
// The sweep
// ============================================================================

/// Why a sweep ended (`TelemetryIngestionBudgetSweepStopReason`): only
/// `done` means every scope was looked at.
pub mod stop {
    /// Every scope was looked at.
    pub const DONE: &str = "done";
    /// Valkey could not be read.
    pub const COUNTERS_UNAVAILABLE: &str = "counters-unavailable";
    /// Too many pages failed in a row.
    pub const TOO_MANY_FAILED_PAGES: &str = "too-many-failed-pages";
    /// The sweep's own deadline passed.
    pub const DEADLINE: &str = "deadline";
    /// The run was told to stop.
    pub const LOCK_LOST: &str = "lock-lost";
}

/// What a sweep did (`TelemetryIngestionBudgetSweepSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepSummary {
    /// Why it ended.
    pub stop_reason: &'static str,
    /// The budget day it read.
    pub day_id: String,
    /// Scopes read.
    pub scopes_scanned: u64,
    /// Pages that failed.
    pub pages_failed: u64,
    /// Rows written.
    pub rows_written: u64,
    /// Notices sent.
    pub notices_sent: u64,
}

impl SweepSummary {
    /// Ends the sweep where the counters cannot be read: nothing is published of what is unknown.
    fn stop_without_counters(&mut self) {
        self.stop_reason = stop::COUNTERS_UNAVAILABLE;
        one_failed(
            "pages of budget scopes",
            &"the budget counters could not be read",
        );
    }
}

/// One page's outcome (`PageResult`).
struct PageResult {
    counters_available: bool,
    rows_written: u64,
    notices_sent: u64,
}

/// What a sweep reads and writes with.
struct Sweep<'a> {
    deps: &'a ExecutorDeps,
    clickhouse: &'a ClickHouseClient,
    instance: InstanceSettings,
    day: BudgetDay,
    ingestion: DateTime<Utc>,
    retention: DateTime<Utc>,
    registered: BTreeSet<String>,
    overrides: HashMap<Uuid, Option<ProjectOverrides>>,
    project_names: HashMap<String, Option<String>>,
}

impl Sweep<'_> {
    fn cache(&self) -> &dyn CacheBackend {
        &*self.deps.cache
    }

    /// One page of scopes: their rows written, their names registered and
    /// their owners told (`publishPage`).
    async fn publish_page(&mut self, members: &[ActiveMember]) -> Result<PageResult, String> {
        let scopes = resolve_scopes(
            &self.deps.pool,
            members,
            &self.instance,
            &mut self.overrides,
        )
        .await
        .map_err(|error| error.to_string())?;
        if scopes.is_empty() {
            return Ok(PageResult {
                counters_available: true,
                rows_written: 0,
                notices_sent: 0,
            });
        }
        let keys: Vec<String> = scopes
            .iter()
            .map(|scope| {
                budget_day_key(
                    &self.day.id,
                    scope.member.scope.as_str(),
                    &scope.member.scope_id,
                    &scope.member.signal_slug,
                )
            })
            .collect();
        let Some(counters) = read_day_counters(Some(self.cache()), &keys).await else {
            return Ok(PageResult {
                counters_available: false,
                rows_written: 0,
                notices_sent: 0,
            });
        };

        let mut rows: Vec<Value> = Vec::new();
        let mut names_by_project: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (scope, counted) in scopes.iter().zip(&counters) {
            for row in scope_rows(scope, counted, self.ingestion, self.retention) {
                if let Some(name) = row.get("name").and_then(Value::as_str) {
                    names_by_project
                        .entry(scope.member.project_id.clone())
                        .or_default()
                        .insert(name.to_string());
                }
                rows.push(row);
            }
        }
        if !rows.is_empty() {
            let mut body = Vec::with_capacity(rows.len() * 512);
            for row in &rows {
                body.extend_from_slice(
                    &serde_json::to_vec(row).map_err(|error| error.to_string())?,
                );
                body.push(b'\n');
            }
            self.clickhouse
                .insert_json_each_row_bytes("MetricItemV3", &body)
                .await
                .map_err(|error| error.to_string())?;
            self.register_metric_names(names_by_project).await;
        }
        let notices_sent = self.send_notices(&scopes, &counters).await;
        Ok(PageResult {
            counters_available: true,
            rows_written: u64::try_from(rows.len()).unwrap_or(u64::MAX),
            notices_sent,
        })
    }

    /// Puts the names in each project's metric catalog, with their unit and
    /// description, once per project and name a sweep (`registerMetricNames`).
    async fn register_metric_names(&mut self, names_by_project: HashMap<String, BTreeSet<String>>) {
        for (project_id, names) in names_by_project {
            let entries: Vec<MetricTypeEntry> = names
                .into_iter()
                .filter(|name| !self.registered.contains(&format!("{project_id}:{name}")))
                .map(|name| MetricTypeEntry {
                    description: Some(metric_description(&name)),
                    unit: Some(metric_unit(&name).to_string()),
                    name,
                    ..MetricTypeEntry::default()
                })
                .collect();
            if entries.is_empty() {
                continue;
            }
            index_metric_name_service_name_map(
                &self.deps.pool,
                &self.deps.service,
                self.deps.valkey.as_deref(),
                &project_id,
                &entries,
            )
            .await;
            for entry in entries {
                self.registered
                    .insert(format!("{project_id}:{}", entry.name));
            }
        }
    }

    /// Has each scope's Project Owners told what is due today and is not told yet: that the budget
    /// was used up, else that it crossed the warning. It is claimed on the day hash once it is
    /// written down, so that the next sweep finds what could not be (`sendNotices`).
    async fn send_notices(&mut self, scopes: &[SweepScope], counters: &[DayCounters]) -> u64 {
        let mut sent = 0;
        for (scope, counted) in scopes.iter().zip(counters) {
            let is_used_up = counted.exhausted_at.is_some();
            let is_due = if is_used_up {
                counted.exhausted_notice_sent_at.is_none()
            } else {
                counted.warning_crossed_at.is_some() && counted.warning_notice_sent_at.is_none()
            };
            if scope.limits.daily_budget.bytes.is_none() || !is_due {
                continue;
            }
            let kind = if is_used_up {
                NoticeKind::Exhausted
            } else {
                NoticeKind::Warning
            };
            let day_key = budget_day_key(
                &self.day.id,
                scope.member.scope.as_str(),
                &scope.member.scope_id,
                &scope.member.signal_slug,
            );
            if let Err(error) = self.owe_notice(kind, scope, counted, &day_key).await {
                tracing::error!(
                    "TelemetryIngestionBudgetMetrics: could not have the owners of project {} told about its {} ingestion budget: {error}",
                    scope.member.project_id,
                    scope.member.signal_slug
                );
                one_failed("notices to owners", &error);
                continue;
            }
            let now_ms = Utc::now().timestamp_millis();
            let claimed = claim_notice(self.cache(), &day_key, kind.field(), now_ms).await;
            if is_used_up {
                // The warning is not sent after the budget is used up.
                let warning = NoticeKind::Warning.field();
                claim_notice(self.cache(), &day_key, warning, now_ms).await;
            }
            sent += u64::from(claimed);
        }
        sent
    }

    /// Writes down the notice of a scope's budget, for a job of its own to send.
    async fn owe_notice(
        &mut self,
        kind: NoticeKind,
        scope: &SweepScope,
        counted: &DayCounters,
        day_key: &str,
    ) -> Result<(), String> {
        let project_id =
            Uuid::parse_str(&scope.member.project_id).map_err(|error| error.to_string())?;
        let project_name = match self.project_names.entry(scope.member.project_id.clone()) {
            Entry::Occupied(known) => known.get().clone(),
            Entry::Vacant(unknown) => {
                let name: Option<String> = sqlx::query_scalar::<_, Option<String>>(
                    r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(|error| error.to_string())?
                .flatten();
                unknown.insert(name).clone()
            }
        };
        let link = usage_page_link(self.deps, &scope.member.project_id);
        let Some(built) = notice(
            kind,
            project_name.as_deref(),
            scope,
            counted,
            self.instance.warning_percent,
            self.day.resets_at,
            link.as_deref(),
        ) else {
            return Ok(());
        };
        let owed = BudgetNotice {
            project_id,
            kind,
            day_key: day_key.to_string(),
            resets_at: self.day.resets_at,
            subject: built.subject,
            paragraphs: built.paragraphs,
            link,
            html: String::new(),
        };
        owed.of_the_day()
            .write_down(&self.deps.pool)
            .await
            .map_err(|error| error.to_string())
    }
}

/// The days the series are kept (`GlobalConfig.monitorMetricRetentionInDays`).
async fn retention_days(pool: &PgPool) -> i64 {
    match sqlx::query_scalar::<_, Option<i32>>(
        r#"SELECT "monitorMetricRetentionInDays" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    {
        Ok(Some(Some(days))) if days > 0 => i64::from(days),
        Ok(_) => DEFAULT_RETENTION_DAYS,
        Err(error) => {
            tracing::error!(%error, "TelemetryIngestionBudgetMetrics: could not read the monitor metric retention; using the default.");
            one_failed("monitor metric retention", &error);
            DEFAULT_RETENTION_DAYS
        }
    }
}

/// Every scope counted today, a page at a time (`publishAll`), until
/// `should_continue` says no or `deadline` passes.
pub async fn publish_all(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    now: DateTime<Utc>,
    should_continue: &(dyn Fn() -> bool + Send + Sync),
    deadline: DateTime<Utc>,
) -> SweepSummary {
    let instance = match try_read_instance_settings(&deps.pool).await {
        Ok(settings) => settings,
        Err(error) => {
            tracing::error!(%error, "TelemetryIngestionBudgetMetrics: could not read the instance's ingestion budgets; using the defaults.");
            one_failed("instance ingestion budget settings", &error);
            InstanceSettings::default()
        }
    };
    let day = compute_budget_day(now, Some(&instance.reset_time), Some(&instance.timezone));
    let mut summary = SweepSummary {
        stop_reason: stop::DONE,
        day_id: day.id.clone(),
        scopes_scanned: 0,
        pages_failed: 0,
        rows_written: 0,
        notices_sent: 0,
    };
    let Some(members) = list_active_members(&*deps.cache, &day.id).await else {
        summary.stop_without_counters();
        return summary;
    };
    let retention = now + ChronoDuration::days(retention_days(&deps.pool).await);
    let mut sweep = Sweep {
        deps,
        clickhouse,
        instance,
        day,
        ingestion: now,
        retention,
        registered: BTreeSet::new(),
        overrides: HashMap::new(),
        project_names: HashMap::new(),
    };
    let mut consecutive_failed = 0u32;
    for page in members.chunks(SWEEP_PAGE_SIZE) {
        if !should_continue() {
            summary.stop_reason = stop::LOCK_LOST;
            break;
        }
        if Utc::now() >= deadline {
            summary.stop_reason = stop::DEADLINE;
            break;
        }
        summary.scopes_scanned += u64::try_from(page.len()).unwrap_or(u64::MAX);
        match sweep.publish_page(page).await {
            Ok(result) if !result.counters_available => {
                one_failed("budget counters", &"the counters could not be read");
                summary.stop_without_counters();
                break;
            }
            Ok(result) => {
                summary.rows_written += result.rows_written;
                summary.notices_sent += result.notices_sent;
                consecutive_failed = 0;
            }
            Err(error) => {
                summary.pages_failed += 1;
                consecutive_failed += 1;
                tracing::error!(
                    "TelemetryIngestionBudgetMetrics: could not publish {} budget scope(s); skipping them this tick: {error}",
                    page.len()
                );
                one_failed("pages of budget scopes", &error);
                if consecutive_failed >= SWEEP_MAX_CONSECUTIVE_FAILED_PAGES {
                    summary.stop_reason = stop::TOO_MANY_FAILED_PAGES;
                    break;
                }
            }
        }
    }
    tracing::debug!(
        "TelemetryIngestionBudgetMetrics: {} - {} scope(s) on budget day {}, {} row(s), {} notice(s).",
        summary.stop_reason,
        summary.scopes_scanned,
        summary.day_id,
        summary.rows_written,
        summary.notices_sent
    );
    summary
}

/// Runs [`PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS`] as the worker runs it.
#[derive(Debug)]
pub struct PublishTelemetryIngestionBudgetMetrics {
    deps: ExecutorDeps,
}

impl PublishTelemetryIngestionBudgetMetrics {
    /// The job, reading and writing through `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for PublishTelemetryIngestionBudgetMetrics {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(clickhouse) = self.deps.clickhouse.as_ref() else {
            return Err(HandlerError::Failed(format!(
                "{PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS} needs ClickHouse, where the series are written, and this server has none."
            )));
        };
        let job_deadline = ctx.deadline.clone();
        let now = Utc::now();
        let summary = publish_all(
            &self.deps,
            clickhouse,
            now,
            &move || !job_deadline.has_passed(),
            now + ChronoDuration::seconds(SWEEP_DEADLINE_SECONDS),
        )
        .await;
        let words = format!(
            "{PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS}: {}, {} row(s) for {} scope(s), {} notice(s).",
            summary.stop_reason, summary.rows_written, summary.scopes_scanned, summary.notices_sent
        );
        tracing::debug!("{words}");
        Ok(JobExecutionResult {
            records_processed: summary.rows_written,
            summary: words,
        })
    }
}

/// Puts the jobs on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS,
        Arc::new(PublishTelemetryIngestionBudgetMetrics::new(deps.clone())),
    );
    register_notice::<BudgetNotice>(registry, deps);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_db_pg::testing::fresh_pool;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_notifications::test_mail::TestMail;
    use ou_runtime::job_failures::heard;
    use ou_workers::testing::{run_owed_notices, seed_project};

    fn scope(
        scope: BudgetScope,
        signal: Option<BudgetSignal>,
        daily: Option<f64>,
        source: Option<&'static str>,
    ) -> SweepScope {
        SweepScope {
            member: ActiveMember {
                project_id: "p".to_string(),
                scope,
                scope_id: "s".to_string(),
                signal_slug: signal
                    .map_or(BUDGET_TOTAL_SIGNAL_SLUG, BudgetSignal::slug)
                    .to_string(),
            },
            signal,
            is_total: signal.is_none(),
            limits: ScopeLimits {
                daily_budget: Limit {
                    bytes: daily,
                    source,
                },
                rate_limit: NO_LIMIT,
            },
            ingestion_key_name: Some("edge".to_string()),
            team_or_label_name: Some("Payments".to_string()),
        }
    }

    #[test]
    fn members_are_read_as_the_gate_writes_them() {
        assert_eq!(
            parse_active_member("p|ingestion-key|k|logs"),
            Some(ActiveMember {
                project_id: "p".to_string(),
                scope: BudgetScope::IngestionKey,
                scope_id: "k".to_string(),
                signal_slug: "logs".to_string(),
            })
        );
        assert_eq!(parse_active_member("p|project|p"), None);
        assert_eq!(parse_active_member("p|project||logs"), None);
        assert_eq!(parse_active_member("p|tenant|p|logs"), None);
        assert_eq!(parse_active_member("p|project|p|logs|x"), None);
    }

    #[test]
    fn amounts_read_as_node_writes_them() {
        assert_eq!(format_amount(10.0), "10");
        assert_eq!(format_amount(1234.0), "1,234");
        assert_eq!(format_amount(1.5), "1.5");
        assert_eq!(format_amount(1234.56789), "1,234.568");
        assert_eq!(format_amount(0.123456), "0.123");
        assert_eq!(format_amount(0.0), "0");
        assert_eq!(format_gb(512.0 * 1024.0 * 1024.0), "0.5\u{00A0}GB");
        let resets = Utc.with_ymd_and_hms(2026, 12, 17, 9, 5, 0).single();
        assert_eq!(
            resets.map(format_resets_at).as_deref(),
            Some("2026-12-17 09:05 UTC")
        );
    }

    #[test]
    fn only_figures_above_zero_are_posted_with_the_scope_in_the_attributes() {
        let now = Utc::now();
        let key = scope(
            BudgetScope::IngestionKey,
            Some(BudgetSignal::Logs),
            Some(1000.0),
            Some(source::INGESTION_KEY),
        );
        let counted = DayCounters {
            used_bytes: 250.0,
            throttled_requests: 3.0,
            ..DayCounters::default()
        };
        let rows = scope_rows(&key, &counted, now, now);
        let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                metric::USED_BYTES,
                metric::USED_PERCENT,
                metric::THROTTLED_REQUESTS
            ]
        );
        assert_eq!(rows[1]["value"], json!(25.0));
        assert_eq!(rows[0]["attributes"]["ingestionKeyId"], "s");
        assert_eq!(rows[0]["attributes"]["ingestionKeyName"], "edge");
        assert_eq!(rows[0]["primaryEntityType"], "Unknown");
        assert!(scope_rows(&key, &DayCounters::default(), now, now).is_empty());
        let team = scope(BudgetScope::Team, Some(BudgetSignal::Traces), None, None);
        let rows = scope_rows(&team, &counted, now, now);
        // No budget: no percent.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["attributes"]["teamName"], "Payments");
        assert!(rows[0]["attributes"].get("ingestionKeyId").is_none());
    }

    #[test]
    fn notices_say_whose_budget_and_who_can_change_it() -> Result<(), &'static str> {
        let resets = Utc::now();
        let counted = DayCounters {
            used_bytes: 850.0,
            ..DayCounters::default()
        };
        let project = scope(
            BudgetScope::Project,
            Some(BudgetSignal::SecurityEvents),
            Some(1000.0),
            Some(source::PROJECT_SHARE),
        );
        let warning = notice(
            NoticeKind::Warning,
            Some(" Acme "),
            &project,
            &counted,
            80.0,
            resets,
            None,
        )
        .ok_or("a budget with a limit has a notice")?;
        assert_eq!(
            warning.subject,
            "Security events ingestion budget 85% used in Acme"
        );
        assert!(warning.html.contains("(the warning is at 80%)"));
        assert!(warning
            .html
            .contains("Project Owners and Project Admins can change this signal&#39;s budget"));
        assert!(warning.html.contains(
            "See today&#39;s budgets under Project Settings &gt; Telemetry &amp; APM &gt; Usage."
        ));

        let key = scope(
            BudgetScope::IngestionKey,
            Some(BudgetSignal::Logs),
            Some(1000.0),
            Some(source::INGESTION_KEY),
        );
        let used_up = notice(
            NoticeKind::Exhausted,
            None,
            &key,
            &counted,
            80.0,
            resets,
            Some("http://h/dashboard/p/settings/usage-history"),
        )
        .ok_or("a key with a limit has a notice")?;
        assert_eq!(
            used_up.subject,
            "Logs ingestion budget used up for ingestion key \"edge\" in your project"
        );
        assert!(used_up
            .html
            .starts_with("The ingestion key &quot;edge&quot; of your project has used up"));
        assert!(used_up
            .html
            .contains("<a href=\"http://h/dashboard/p/settings/usage-history\">"));

        let total = scope(
            BudgetScope::Project,
            None,
            Some(1000.0),
            Some(source::INSTANCE),
        );
        let total_notice = notice(
            NoticeKind::Exhausted,
            Some("Acme"),
            &total,
            &counted,
            80.0,
            resets,
            None,
        );
        assert_eq!(
            total_notice.map(|notice| notice.subject).as_deref(),
            Some("Total ingestion budget used up in Acme")
        );

        let label = scope(
            BudgetScope::Label,
            Some(BudgetSignal::Traces),
            Some(1000.0),
            Some(source::LABEL),
        );
        let label_notice = notice(
            NoticeKind::Warning,
            Some("Acme"),
            &label,
            &counted,
            80.0,
            resets,
            None,
        );
        assert_eq!(
            label_notice.map(|notice| notice.subject).as_deref(),
            Some("Traces ingestion budget 85% used for the label \"Payments\" in Acme")
        );

        let unlimited = scope(BudgetScope::Project, Some(BudgetSignal::Logs), None, None);
        assert_eq!(
            notice(
                NoticeKind::Warning,
                Some("Acme"),
                &unlimited,
                &counted,
                80.0,
                resets,
                None
            ),
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn telemetry_budget_metrics_coverage_push_notices_and_live_sweep(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: metric_description/unit across suffixes, notice variants (Team Warning/Exhausted, Total Warning, Project Warning/Exhausted, Key Warning)
        assert!(metric_description(metric::USED_BYTES).contains("at the size they are stored in"));
        assert!(!metric_description(metric::USED_PERCENT).is_empty());
        assert!(!metric_description(metric::DROPPED_BYTES).is_empty());
        assert!(!metric_description(metric::THROTTLED_REQUESTS).is_empty());
        assert_eq!(metric_unit(metric::USED_BYTES), "By");
        assert_eq!(metric_unit(metric::USED_PERCENT), "%");
        assert_eq!(metric_unit(metric::THROTTLED_REQUESTS), "{request}");

        let resets = Utc
            .with_ymd_and_hms(2026, 12, 18, 0, 0, 0)
            .single()
            .ok_or("resets")?;
        let counted = DayCounters {
            used_bytes: 850.0,
            dropped_bytes: 10.0,
            dropped_requests: 1.0,
            throttled_requests: 2.0,
            warning_crossed_at: Some(1_766_000_000_000),
            exhausted_at: Some(1_766_001_000_000),
            warning_notice_sent_at: None,
            exhausted_notice_sent_at: None,
        };
        let team_scope = scope(
            BudgetScope::Team,
            Some(BudgetSignal::Metrics),
            Some(1000.0),
            Some(source::TEAM),
        );
        assert!(notice(
            NoticeKind::Warning,
            Some("Acme"),
            &team_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());
        assert!(notice(
            NoticeKind::Exhausted,
            Some("Acme"),
            &team_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());
        let total_scope = scope(
            BudgetScope::Project,
            None,
            Some(1000.0),
            Some(source::INSTANCE),
        );
        assert!(notice(
            NoticeKind::Warning,
            Some("Acme"),
            &total_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());
        let proj_scope = scope(
            BudgetScope::Project,
            Some(BudgetSignal::Logs),
            Some(1000.0),
            Some(source::PROJECT),
        );
        assert!(notice(
            NoticeKind::Warning,
            Some("Acme"),
            &proj_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());
        assert!(notice(
            NoticeKind::Exhausted,
            Some("Acme"),
            &proj_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());
        let key_scope = scope(
            BudgetScope::IngestionKey,
            Some(BudgetSignal::Logs),
            Some(1000.0),
            Some(source::INGESTION_KEY),
        );
        assert!(notice(
            NoticeKind::Warning,
            Some("Acme"),
            &key_scope,
            &counted,
            80.0,
            resets,
            None
        )
        .is_some());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch_db, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?
        else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let local_cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(1000));

        // usage_page_link variants (missing HOST, http, https)
        let mut deps_https =
            ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&local_cache));
        deps_https.env = Arc::new(ou_config::EnvSource::from_pairs([
            ("HOST", "status.acme.test/"),
            ("HTTP_PROTOCOL", "https"),
        ]));
        assert_eq!(
            usage_page_link(&deps_https, "p1").as_deref(),
            Some("https://status.acme.test/dashboard/p1/settings/usage-history")
        );
        let mut deps_http = deps_https.clone();
        deps_http.env = Arc::new(ou_config::EnvSource::from_pairs([("HOST", "localhost")]));
        assert_eq!(
            usage_page_link(&deps_http, "p1").as_deref(),
            Some("http://localhost/dashboard/p1/settings/usage-history")
        );
        let mut deps_no_host = deps_https.clone();
        deps_no_host.env = Arc::new(ou_config::EnvSource::default());
        assert!(usage_page_link(&deps_no_host, "p1").is_none());

        // retention_days default & custom GlobalConfig value
        assert_eq!(retention_days(&pool).await, DEFAULT_RETENTION_DAYS);
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "monitorMetricRetentionInDays", "createdAt", "updatedAt", "version")
               VALUES ('00000000-0000-0000-0000-000000000000', 45, NOW(), NOW(), 1)
               ON CONFLICT ("_id") DO UPDATE SET "monitorMetricRetentionInDays" = 45"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(retention_days(&pool).await, 45);

        // Execute job without ClickHouse -> returns HandlerError::Failed
        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps_no_host);
        let spec =
            ou_workers::catalog::find_job_spec(PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS, false)
                .ok_or("missing budget metrics spec")?;
        let ctx = WorkerJobContext::new(
            PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS,
            ou_workers::queues::QueueName::Worker,
            json!({}),
            ou_workers::execution::JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        );
        let exec_no_ch = PublishTelemetryIngestionBudgetMetrics::new(deps_no_host.clone());
        assert!(exec_no_ch.execute(spec, &ctx).await.is_err());

        // A cache that is away -> COUNTERS_UNAVAILABLE
        let now = Utc::now();
        let mut deps_away = deps_no_host.clone();
        deps_away.cache = Arc::new(ou_cache::testing::ValkeyAway);
        let away = publish_all(
            &deps_away,
            &ch,
            now,
            &|| true,
            now + ChronoDuration::seconds(30),
        )
        .await;
        assert_eq!(away.stop_reason, stop::COUNTERS_UNAVAILABLE);

        // Live PG + ClickHouse sweep, with a Valkey and without one, publishing MetricItemV3
        // rows and sending owner notices
        for cache in ou_cache::testing::each_server_cache().await? {
            let pid = Uuid::new_v4();
            let uid = Uuid::new_v4();
            let team_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "logsDailyIngestionBudgetInGB", "createdAt", "updatedAt", "version")
                   VALUES ($1, 'Budget Proj', $2, 1.0, NOW(), NOW(), 1)"#,
            )
            .bind(pid)
            .bind(format!("bm-{}", pid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Budget Owner', $3, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("owner-{}@example.com", uid.simple()))
            .bind(format!("owner-{}", uid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
            )
            .bind(team_id)
            .bind(pid)
            .bind(format!("owners-{}", team_id.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, 'ProjectOwner', NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(team_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(team_id)
            .bind(uid)
            .execute(&pool)
            .await?;

            let label_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'ProdLabel', $3, '#ff0000', NOW(), NOW(), 1)"#,
            )
            .bind(label_id)
            .bind(pid)
            .bind(format!("prod-label-{}", label_id.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TelemetryIngestionTeamLabelBudget" ("_id", "projectId", "teamId", "logsDailyIngestionBudgetInGB", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, 2.0, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(team_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TelemetryIngestionTeamLabelBudget" ("_id", "projectId", "labelId", "logsDailyIngestionBudgetInGB", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, 3.0, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(label_id)
            .execute(&pool)
            .await?;
            let tl_members = vec![
                ActiveMember {
                    project_id: pid.to_string(),
                    signal_slug: "logs".to_string(),
                    scope: BudgetScope::Team,
                    scope_id: team_id.to_string(),
                },
                ActiveMember {
                    project_id: pid.to_string(),
                    signal_slug: "logs".to_string(),
                    scope: BudgetScope::Label,
                    scope_id: label_id.to_string(),
                },
            ];
            let tl_owners = read_team_and_label_budgets(&pool, &tl_members).await?;
            assert_eq!(tl_owners.len(), 2);

            // A budget day in the future, so parallel suites on the same Valkey never collide.
            let test_now = Utc
                .with_ymd_and_hms(2039, 11, 20, 12, 0, 0)
                .single()
                .ok_or("test_now")?;
            let day = compute_budget_day(test_now, None, None);
            let active_key = budget_active_set_key(&day.id);
            let member_warn = format!("{pid}|project|{pid}|logs");
            let member_exh = format!("{pid}|project|{pid}|total");
            let day_key_warn = budget_day_key(&day.id, "project", &pid.to_string(), "logs");
            let day_key_exh = budget_day_key(&day.id, "project", &pid.to_string(), "total");

            let kept = std::time::Duration::from_secs(600);
            for member in [&member_warn, &member_exh] {
                cache.set_add_with_expiry(&active_key, member, kept).await?;
            }
            for (day, field, value) in [
                (&day_key_warn, "used", "900000000"),
                (&day_key_warn, "warnedAt", "1766000000000"),
                (&day_key_exh, "used", "2000000000"),
                (&day_key_exh, "exhaustedAt", "1766001000000"),
            ] {
                cache.hash_set_with_expiry(day, field, value, kept).await?;
            }

            let mut deps_live =
                ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache.clone());
            deps_live.env = Arc::new(ou_config::EnvSource::from_pairs([(
                "HOST",
                "status.acme.test",
            )]));
            deps_live.clickhouse = Some(ch.clone());

            // 1) LOCK_LOST stop reason
            let lost = publish_all(
                &deps_live,
                &ch,
                test_now,
                &|| false,
                Utc::now() + ChronoDuration::seconds(30),
            )
            .await;
            assert_eq!(lost.stop_reason, stop::LOCK_LOST);

            // 2) DEADLINE stop reason
            let expired = publish_all(
                &deps_live,
                &ch,
                test_now,
                &|| true,
                Utc::now() - ChronoDuration::seconds(5),
            )
            .await;
            assert_eq!(expired.stop_reason, stop::DEADLINE);

            // 3) Full publish_all writing rows to ClickHouse & sending warning notice
            let ok_sum = publish_all(
                &deps_live,
                &ch,
                test_now,
                &|| true,
                Utc::now() + ChronoDuration::seconds(30),
            )
            .await;
            assert_eq!(ok_sum.stop_reason, stop::DONE);
            assert!(ok_sum.rows_written > 0);

            // 4) Unreachable ClickHouse hits page failure branch
            let mut bad_ch_cfg = ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1");
            bad_ch_cfg.request_timeout = std::time::Duration::from_millis(200);
            let bad_ch = ClickHouseClient::new(bad_ch_cfg)?;
            let fail_sum = publish_all(
                &deps_live,
                &bad_ch,
                test_now,
                &|| true,
                Utc::now() + ChronoDuration::seconds(30),
            )
            .await;
            assert_eq!(fail_sum.pages_failed, 1);

            // 5) Job executor execute() with ClickHouse present succeeds
            let exec_live = PublishTelemetryIngestionBudgetMetrics::new(deps_live.clone());
            let job_res = exec_live.execute(spec, &ctx).await?;
            assert!(job_res
                .summary
                .contains(PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS));

            for key in [&active_key, &day_key_warn, &day_key_exh] {
                cache.delete(key).await?;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn owners_whose_email_was_refused_are_told_by_the_next_run_while_the_day_goes_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = TestMail::default();
        let mail_service = mail.service(Arc::clone(&service));
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), service, cache).with_mail_service(mail_service);
        let mut registry = DomainExecutorRegistry::ported_only();
        register_executors(&mut registry, &deps);

        let (project_id, _) = seed_project(&pool, &["ada", "ben"]).await?;
        let notice = |day_key: &str, resets_at: DateTime<Utc>| BudgetNotice {
            project_id,
            kind: NoticeKind::Exhausted,
            day_key: day_key.to_string(),
            resets_at,
            subject: format!("Used up: {day_key}"),
            paragraphs: Vec::new(),
            link: None,
            html: "Nothing is stored.".to_string(),
        };
        let today = notice("today", Utc::now() + ChronoDuration::hours(1)).of_the_day();
        let yesterday = notice("yesterday", Utc::now() - ChronoDuration::hours(1)).of_the_day();
        for notice in [&today, &yesterday] {
            notice.write_down(&pool).await?;
        }

        mail.refuse_address("ada@example.com");
        assert_eq!(run_owed_notices(&registry, &pool).await?.len(), 1);
        let told = |name: &str| (format!("{name}@example.com"), "Used up: today".to_string());
        assert_eq!(mail.taken(), [told("ben")]);

        // The sweep that finds the same day again adds nothing to it.
        today.write_down(&pool).await?;
        mail.take_every_address();
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        assert_eq!(mail.taken(), [told("ben"), told("ada")]);
        today.write_down(&pool).await?;
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        assert_eq!(mail.taken().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn publish_all_reports_failure_when_stores_cannot_be_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        pool.close().await;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let ch = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let now = Utc::now();

        let deps_closed_pg = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(ou_cache::LocalCacheBackend::new(16)),
        );
        let (_, failures) = heard(publish_all(
            &deps_closed_pg,
            &ch,
            now,
            &|| true,
            now + ChronoDuration::seconds(30),
        ))
        .await;
        assert!(
            failures
                .iter()
                .any(|failure| failure.what == "instance ingestion budget settings"),
            "{failures:?}"
        );
        assert!(
            failures
                .iter()
                .any(|failure| failure.what == "monitor metric retention"),
            "{failures:?}"
        );

        let deps_away = ExecutorDeps::new(pool, service, Arc::new(ou_cache::testing::ValkeyAway));
        let (summary, failures) = heard(publish_all(
            &deps_away,
            &ch,
            now,
            &|| true,
            now + ChronoDuration::seconds(30),
        ))
        .await;
        assert_eq!(summary.stop_reason, stop::COUNTERS_UNAVAILABLE);
        assert!(
            failures
                .iter()
                .any(|failure| failure.what == "active budget scopes"),
            "{failures:?}"
        );
        Ok(())
    }
}
