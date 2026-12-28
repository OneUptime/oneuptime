//! Telemetry usage (#14411): how many GB of each signal each resource of a
//! project sent on each UTC day, as the daily metering counts it into
//! `TelemetryUsageBilling`, and - where billing is on and the caller reads
//! billing - what it cost. A port of Node's `TelemetryUsageAPI`,
//! `TelemetryUsageReads`, `TelemetryUsageResourceNames` and
//! `Types/Telemetry/TelemetryUsage`:
//!
//! - `GET /telemetry-usage/project?startDay=&endDay=`: the caller's project
//!   (Project Settings > Telemetry & APM > Usage);
//! - `GET /telemetry-usage/admin/projects?startDay=&endDay=&sortBy=&sortOrder=&skip=&limit=`:
//!   every project's, for the instance admin (Admin Dashboard > Telemetry
//!   Usage);
//! - `GET /telemetry-usage/admin/projects/:projectId?startDay=&endDay=`: one
//!   project's, for the instance admin.
//!
//! A range is UTC days written `YYYY-MM-DD`, both ends included. Exceptions
//! are a signal of their own on these pages, never a product: a Traces or
//! Logs row keeps the bytes it is billed for and says how much of them were
//! exceptions, which the reads show as Exceptions and the rest as Traces or
//! Logs.

pub(crate) use crate::cloud_shared::js_number;
use crate::shown_image_access::{build_pg_service, enrich_props_for_project, extract_row_uuid};
use crate::state::CoreDomainState;
use crate::{
    assert_authenticated_project_principal, assert_credentials_present, assert_master_admin,
    assert_tenant_scoped, authenticate, DomainError,
};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ou_base_api::session_token::is_uuid_text;
use ou_config::js;
use ou_db_pg::{find_table, HeldPermissions, InteractionProps, PgService};
use ou_wire::pagination::LIMIT_MAX;
use serde_json::{Map, Value};
use sqlx::Row as _;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// One project's usage, under `/api` (`TELEMETRY_USAGE_PROJECT_ROUTE`).
pub const TELEMETRY_USAGE_PROJECT_ROUTE: &str = "/telemetry-usage/project";

/// Every project's usage, and (then `/<projectId>`) any one project's, for
/// the instance admin (`TELEMETRY_USAGE_ADMIN_PROJECTS_ROUTE`).
pub const TELEMETRY_USAGE_ADMIN_PROJECTS_ROUTE: &str = "/telemetry-usage/admin/projects";

const LOGS: &str = "Logs";
const METRICS: &str = "Metrics";
const TRACES: &str = "Traces";
const PROFILES: &str = "Profiles";
const SESSION_REPLAY: &str = "Session Replay";
const SECURITY_EVENTS: &str = "Security Events";

/// The signal the exceptions of Traces and Logs are shown as: never a
/// product (`TELEMETRY_USAGE_EXCEPTIONS_SIGNAL`).
pub const EXCEPTIONS_SIGNAL: &str = "Exceptions";

/// The products usage is counted for (`TELEMETRY_USAGE_PRODUCT_TYPES`).
pub const TELEMETRY_USAGE_PRODUCT_TYPES: &[&str] = &[
    LOGS,
    METRICS,
    TRACES,
    PROFILES,
    SESSION_REPLAY,
    SECURITY_EVENTS,
];

/// The signals the pages show, in their order: every product, and the
/// exceptions after the traces (`TELEMETRY_USAGE_SIGNALS`).
pub const TELEMETRY_USAGE_SIGNALS: &[&str] = &[
    LOGS,
    METRICS,
    TRACES,
    EXCEPTIONS_SIGNAL,
    PROFILES,
    SESSION_REPLAY,
    SECURITY_EVENTS,
];

/// The products that bill the exceptions found in them, Traces first
/// (`EXCEPTION_BILLING_PRODUCT_TYPES`).
const EXCEPTION_BILLING_PRODUCT_TYPES: &[&str] = &[TRACES, LOGS];

/// The longest range a read takes: every day a usage row can be kept
/// (`TELEMETRY_USAGE_MAX_RANGE_IN_DAYS`, three years).
pub const TELEMETRY_USAGE_MAX_RANGE_IN_DAYS: i64 = 3 * 365;

/// The most projects one page of the instance's list holds.
pub const TELEMETRY_USAGE_MAX_PROJECTS_PAGE_SIZE: u64 = 500;

/// The projects a page of the instance's list holds when none is asked for.
pub const TELEMETRY_USAGE_DEFAULT_PROJECTS_PAGE_SIZE: u64 = 50;

/// Who reads what the project's telemetry usage cost
/// (`PROJECT_USAGE_READ_PERMISSIONS`).
pub const PROJECT_USAGE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectBilling",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
];

/// Who reads how much telemetry the project sent: whoever reads its
/// telemetry across the project, and whoever reads its cost
/// (`PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS`).
pub const PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectBilling",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
];

/// What a caller who reads neither is told (`TELEMETRY_USAGE_READ_REFUSAL`).
pub const TELEMETRY_USAGE_READ_REFUSAL: &str = "You need a role that reads this project's telemetry across the whole project (Project Owner, Project Admin, Project Member, Viewer or a Telemetry role), or a billing role, to see its telemetry usage.";

/// What a list sorted by anything else is told
/// (`TELEMETRY_USAGE_SORT_BY_REFUSAL`).
pub fn sort_by_refusal() -> String {
    format!(
        "sortBy must be total, name or one of the signals ({}).",
        TELEMETRY_USAGE_SIGNALS.join(", ")
    )
}

/// The resources usage is counted for whose rows name them: the telemetry
/// row's `primaryEntityType`, the table its id is in, and the columns tried
/// in order for its name (`getTelemetryUsageResourceNameSources`). An
/// `IoTDevice` row carries its fleet's id.
const RESOURCE_NAME_SOURCES: &[(&str, &str, &[&str])] = &[
    ("OpenTelemetry", "Service", &["name"]),
    (
        "RealUserMonitor",
        "RumApplication",
        &["name", "appIdentifier"],
    ),
    ("Host", "Host", &["name", "hostIdentifier"]),
    ("DockerHost", "DockerHost", &["name", "hostIdentifier"]),
    ("PodmanHost", "PodmanHost", &["name", "hostIdentifier"]),
    (
        "KubernetesCluster",
        "KubernetesCluster",
        &["name", "clusterIdentifier"],
    ),
    ("ProxmoxCluster", "ProxmoxCluster", &["name"]),
    ("OpenStackCloud", "OpenStackCloud", &["name"]),
    ("CephCluster", "CephCluster", &["name"]),
    ("StorageArray", "StorageArray", &["name"]),
    ("DockerSwarmCluster", "DockerSwarmCluster", &["name"]),
    ("VMwareVCenter", "VMwareVCenter", &["name"]),
    ("XcpNgPool", "XcpNgPool", &["name"]),
    ("IoTDevice", "IoTFleet", &["name"]),
    (
        "ServerlessFunction",
        "ServerlessFunction",
        &["name", "functionIdentifier"],
    ),
    (
        "CloudResource",
        "CloudResource",
        &["name", "resourceIdentifier"],
    ),
    ("DatabaseServer", "DatabaseServer", &["name"]),
    ("NetworkDevice", "NetworkDevice", &["name", "hostname"]),
    ("ScheduledMaintenance", "ScheduledMaintenance", &["title"]),
];

/// The routes, merged under `/api`.
pub fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route(TELEMETRY_USAGE_PROJECT_ROUTE, get(get_project_usage))
        .route(
            TELEMETRY_USAGE_ADMIN_PROJECTS_ROUTE,
            get(get_admin_projects_usage),
        )
        .route(
            "/telemetry-usage/admin/projects/{projectId}",
            get(get_admin_project_usage),
        )
}

// ============================================================================
// The range
// ============================================================================

/// The days a read covers: `[start, last]`, `days` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageWindow {
    /// The first UTC day.
    pub start: NaiveDate,
    /// The last UTC day, included.
    pub last: NaiveDate,
    /// How many days, both ends counted.
    pub days: i64,
}

impl UsageWindow {
    /// UTC midnight of the first day.
    fn start_at(&self) -> DateTime<Utc> {
        self.start.and_time(NaiveTime::default()).and_utc()
    }

    /// UTC midnight of the day after the last: the window is
    /// `[start_at, end_at)`.
    fn end_at(&self) -> DateTime<Utc> {
        self.last.and_time(NaiveTime::default()).and_utc() + Duration::days(1)
    }

    /// Every day of the window, oldest first, as `YYYY-MM-DD`.
    fn day_names(&self) -> Vec<String> {
        self.start
            .iter_days()
            .take_while(|day| *day <= self.last)
            .map(day_name)
            .collect()
    }
}

/// A UTC day as the reads name it: `YYYY-MM-DD` (`toTelemetryUsageDay`).
fn day_name(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// The UTC day `YYYY-MM-DD` names, or none for anything else
/// (`parseTelemetryUsageDay`): four, two and two digits, a day the calendar
/// has, and - as JavaScript's `Date.UTC` reads years 0 to 99 as 1900 to
/// 1999 - a year from 100 on.
pub fn parse_usage_day(value: &str) -> Option<NaiveDate> {
    let text = js::trim(value).as_bytes();
    let is_digits = |range: std::ops::Range<usize>| {
        text.get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    if text.len() != 10
        || !is_digits(0..4)
        || text.get(4) != Some(&b'-')
        || !is_digits(5..7)
        || text.get(7) != Some(&b'-')
        || !is_digits(8..10)
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        std::str::from_utf8(text.get(range)?).ok()?.parse().ok()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    if year < 100 {
        return None;
    }
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)
}

/// The window a range covers, or the sentence that says why it is not one
/// (`getTelemetryUsageWindow`).
pub fn usage_window(start_day: &str, end_day: &str) -> Result<UsageWindow, String> {
    let (Some(start), Some(last)) = (parse_usage_day(start_day), parse_usage_day(end_day)) else {
        return Err("startDay and endDay are required, as days written YYYY-MM-DD.".to_string());
    };
    if start > last {
        return Err("startDay must not be after endDay.".to_string());
    }
    let days = (last - start).num_days() + 1;
    if days > TELEMETRY_USAGE_MAX_RANGE_IN_DAYS {
        return Err(format!(
            "A range can be at most {TELEMETRY_USAGE_MAX_RANGE_IN_DAYS} days long."
        ));
    }
    Ok(UsageWindow { start, last, days })
}

/// A query parameter as text: empty when it is not there
/// (`readQueryString`).
fn query_text<'a>(query: &'a HashMap<String, String>, name: &str) -> &'a str {
    query.get(name).map_or("", String::as_str)
}

/// The range the request names, or a 400 that says what is wrong with it.
fn read_window(query: &HashMap<String, String>) -> Result<UsageWindow, DomainError> {
    usage_window(query_text(query, "startDay"), query_text(query, "endDay"))
        .map_err(DomainError::BadData)
}

/// A whole number of 0 or more the request names, or `fallback` when it
/// names none (`readWholeNumber`); one too large to count is the largest.
fn read_whole_number(
    query: &HashMap<String, String>,
    name: &str,
    fallback: u64,
) -> Result<u64, DomainError> {
    let raw = query_text(query, name);
    if raw.is_empty() {
        return Ok(fallback);
    }
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DomainError::BadData(format!(
            "{name} must be a whole number."
        )));
    }
    Ok(raw.parse().unwrap_or(u64::MAX))
}

// ============================================================================
// Amounts
// ============================================================================

/// What some usage amounts to: the cost only where the caller may read what
/// usage cost (`TelemetryUsageAmount`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UsageAmount {
    /// GB sent.
    pub data_ingested_in_gb: f64,
    /// What it cost, in US dollars, where cost is counted.
    pub total_cost_in_usd: Option<f64>,
}

impl UsageAmount {
    /// Nothing yet: zero GB, and a zero cost where cost is counted
    /// (`getEmptyTelemetryUsageAmount`).
    pub fn empty(is_cost_included: bool) -> Self {
        Self {
            data_ingested_in_gb: 0.0,
            total_cost_in_usd: is_cost_included.then_some(0.0),
        }
    }

    /// The sum of two amounts; a cost only when both carry one
    /// (`addTelemetryUsageAmounts`).
    pub fn plus(self, other: Self) -> Self {
        Self {
            data_ingested_in_gb: self.data_ingested_in_gb + other.data_ingested_in_gb,
            total_cost_in_usd: match (self.total_cost_in_usd, other.total_cost_in_usd) {
                (Some(first), Some(second)) => Some(first + second),
                _ => None,
            },
        }
    }

    fn to_json(self) -> Value {
        let mut amount = Map::new();
        amount.insert(
            "dataIngestedInGB".to_string(),
            js_number(self.data_ingested_in_gb),
        );
        if let Some(cost) = self.total_cost_in_usd {
            amount.insert("totalCostInUSD".to_string(), js_number(cost));
        }
        Value::Object(amount)
    }
}

/// A sum as text, as a number: 0 for anything that is not a finite one
/// (`toNumber`).
fn to_number(text: Option<&str>) -> f64 {
    text.and_then(|text| js::trim(text).parse::<f64>().ok())
        .filter(|number| number.is_finite())
        .unwrap_or(0.0)
}

/// Usage by signal, and its total: a project's, a day's, a resource's or
/// the instance's.
#[derive(Debug, Clone, PartialEq)]
struct UsageTotals {
    by_product: BTreeMap<&'static str, UsageAmount>,
    total: UsageAmount,
}

impl UsageTotals {
    fn new(is_cost_included: bool) -> Self {
        Self {
            by_product: BTreeMap::new(),
            total: UsageAmount::empty(is_cost_included),
        }
    }

    /// Adds each signal a group of rows holds to its own, and to the total
    /// (`addSignals`).
    fn add_signals(&mut self, amounts: &[(&'static str, UsageAmount)], is_cost_included: bool) {
        for (signal, amount) in amounts {
            let kept = self
                .by_product
                .entry(*signal)
                .or_insert_with(|| UsageAmount::empty(is_cost_included));
            *kept = kept.plus(*amount);
            self.total = self.total.plus(*amount);
        }
    }

    fn by_product_json(&self) -> Value {
        Value::Object(
            self.by_product
                .iter()
                .map(|(signal, amount)| ((*signal).to_string(), amount.to_json()))
                .collect(),
        )
    }

    fn gb_of(&self, signal: &str) -> f64 {
        self.by_product
            .get(signal)
            .map_or(0.0, |amount| amount.data_ingested_in_gb)
    }
}

/// One product's sums over some usage rows, the exceptions taken out of
/// Traces and Logs (`ProductSumRow`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProductSums {
    /// The product's own GB.
    pub data_ingested_in_gb: f64,
    /// The product's own cost.
    pub total_cost_in_usd: f64,
    /// The GB of the exceptions found in it.
    pub exception_data_ingested_in_gb: f64,
    /// The cost of those exceptions.
    pub exception_cost_in_usd: f64,
}

/// The signals a product's sums are shown as (`getSignalAmounts`): the
/// product's own, and - for Traces and Logs that held exceptions - the
/// exceptions apart, the product's own left out when nothing else is.
pub fn signal_amounts(
    product_type: &'static str,
    sums: &ProductSums,
    is_cost_included: bool,
) -> Vec<(&'static str, UsageAmount)> {
    let own = UsageAmount {
        data_ingested_in_gb: sums.data_ingested_in_gb,
        total_cost_in_usd: is_cost_included.then_some(sums.total_cost_in_usd),
    };
    let exceptions = UsageAmount {
        data_ingested_in_gb: sums.exception_data_ingested_in_gb,
        total_cost_in_usd: is_cost_included.then_some(sums.exception_cost_in_usd),
    };
    let has_exceptions = EXCEPTION_BILLING_PRODUCT_TYPES.contains(&product_type)
        && exceptions.data_ingested_in_gb > 0.0;
    let mut amounts = Vec::new();
    if !has_exceptions || own.data_ingested_in_gb > 0.0 {
        amounts.push((product_type, own));
    }
    if has_exceptions {
        amounts.push((EXCEPTIONS_SIGNAL, exceptions));
    }
    amounts
}

/// The product a row names, when usage is counted for it
/// (`isTelemetryUsageProductType`).
fn usage_product_type(value: &str) -> Option<&'static str> {
    TELEMETRY_USAGE_PRODUCT_TYPES
        .iter()
        .copied()
        .find(|product| *product == value)
}

// ============================================================================
// The SQL (TelemetryUsageReads)
// ============================================================================

/// A row's exceptions' GB: the part of a Traces or Logs row's GB its
/// exceptions were, never below 0 nor above the row's (`getExceptionGBSql`).
fn exception_gb_sql(alias: &str) -> String {
    let products = EXCEPTION_BILLING_PRODUCT_TYPES
        .iter()
        .map(|product| format!("'{product}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"(CASE WHEN {alias}"productType" IN ({products}) THEN LEAST(GREATEST(COALESCE({alias}"exceptionDataIngestedInGB", 0), 0), {alias}"dataIngestedInGB") ELSE 0 END)"#
    )
}

/// A row's exceptions' cost: its cost in the share its exceptions were
/// (`getExceptionCostSql`).
fn exception_cost_sql(alias: &str) -> String {
    format!(
        r#"(CASE WHEN {alias}"dataIngestedInGB" > 0 THEN {alias}"totalCostInUSD" * {gb} / {alias}"dataIngestedInGB" ELSE 0 END)"#,
        gb = exception_gb_sql(alias)
    )
}

/// The four sums of a group of rows, as text (`getSignalSumsSql`).
fn signal_sums_sql(alias: &str) -> String {
    let gb = exception_gb_sql(alias);
    let cost = exception_cost_sql(alias);
    [
        format!(
            r#"COALESCE(SUM({alias}"dataIngestedInGB" - {gb}), 0)::text AS "dataIngestedInGB""#
        ),
        format!(r#"COALESCE(SUM({alias}"totalCostInUSD" - {cost}), 0)::text AS "totalCostInUSD""#),
        format!(r#"COALESCE(SUM({gb}), 0)::text AS "exceptionDataIngestedInGB""#),
        format!(r#"COALESCE(SUM({cost}), 0)::text AS "exceptionCostInUSD""#),
    ]
    .join(", ")
}

/// A UTC day of a row, as `YYYY-MM-DD` (`ROW_DAY`).
const ROW_DAY: &str = r#"to_char("createdAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD')"#;

fn read_sums(row: &sqlx::postgres::PgRow) -> Result<ProductSums, sqlx::Error> {
    let text = |column: &str| -> Result<Option<String>, sqlx::Error> { row.try_get(column) };
    Ok(ProductSums {
        data_ingested_in_gb: to_number(text("dataIngestedInGB")?.as_deref()),
        total_cost_in_usd: to_number(text("totalCostInUSD")?.as_deref()),
        exception_data_ingested_in_gb: to_number(text("exceptionDataIngestedInGB")?.as_deref()),
        exception_cost_in_usd: to_number(text("exceptionCostInUSD")?.as_deref()),
    })
}

fn read_failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("reading telemetry usage: {error}"))
}

/// One resource's usage in a range (`TelemetryUsageResourceSummary`).
#[derive(Debug, Clone, PartialEq)]
struct ResourceUsage {
    primary_entity_id: String,
    primary_entity_type: Option<String>,
    totals: UsageTotals,
    /// Each signal's retention, on the newest day it sent it.
    retentions: BTreeMap<&'static str, i64>,
}

/// A resource's retention (`getRetention`): the longest of what it sent but
/// session replays, which its RUM application keeps for days of their own.
pub fn retention_of(by_product: &BTreeMap<&'static str, i64>) -> (Option<i64>, Option<i64>) {
    let retention = by_product
        .iter()
        .filter(|(product, _)| **product != SESSION_REPLAY)
        .map(|(_, days)| *days)
        .fold(None, |longest: Option<i64>, days| {
            Some(longest.unwrap_or(0).max(days))
        });
    let session_replay = by_product
        .get(SESSION_REPLAY)
        .copied()
        .filter(|days| *days != 0);
    (retention, session_replay)
}

/// One project's usage in a window (`TelemetryUsageReads.getProjectUsage`),
/// its resources named as `name_props` may read them.
async fn project_usage(
    state: &CoreDomainState,
    pool: &sqlx::PgPool,
    project_id: Uuid,
    window: &UsageWindow,
    is_cost_included: bool,
    name_props: &InteractionProps,
) -> Result<Value, DomainError> {
    let sums = signal_sums_sql("");
    let filter =
        r#""projectId" = $1 AND "createdAt" >= $2 AND "createdAt" < $3 AND "deletedAt" IS NULL"#;
    let day_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {ROW_DAY} AS "day", "productType" AS "productType", {sums} FROM "TelemetryUsageBilling" WHERE {filter} GROUP BY 1, 2"#
    )))
    .bind(project_id)
    .bind(window.start_at())
    .bind(window.end_at())
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;
    let resource_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "primaryEntityId"::text AS "primaryEntityId", "primaryEntityType" AS "primaryEntityType", "productType" AS "productType", {sums}, (ARRAY_AGG("retainTelemetryDataForDays" ORDER BY "createdAt" DESC))[1] AS "retentionInDays" FROM "TelemetryUsageBilling" WHERE {filter} GROUP BY 1, 2, 3"#
    )))
    .bind(project_id)
    .bind(window.start_at())
    .bind(window.end_at())
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;
    // The newest day counted at all, so an empty range can say why.
    let latest_day: Option<String> = sqlx::query_scalar(
        r#"SELECT to_char(MAX("createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS "latestDay" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(read_failed)?;

    let mut summary = UsageTotals::new(is_cost_included);
    let mut days: Vec<(String, UsageTotals)> = window
        .day_names()
        .into_iter()
        .map(|day| (day, UsageTotals::new(is_cost_included)))
        .collect();
    let day_index: HashMap<String, usize> = days
        .iter()
        .enumerate()
        .map(|(index, (day, _))| (day.clone(), index))
        .collect();
    for row in &day_rows {
        let day: Option<String> = row.try_get("day").map_err(read_failed)?;
        let product: String = row.try_get("productType").map_err(read_failed)?;
        let Some(product) = usage_product_type(&product) else {
            continue;
        };
        let Some((_, day_totals)) = day
            .and_then(|day| day_index.get(&day).copied())
            .and_then(|index| days.get_mut(index))
        else {
            continue;
        };
        let amounts = signal_amounts(
            product,
            &read_sums(row).map_err(read_failed)?,
            is_cost_included,
        );
        day_totals.add_signals(&amounts, is_cost_included);
        summary.add_signals(&amounts, is_cost_included);
    }

    let mut resources: Vec<ResourceUsage> = Vec::new();
    let mut resource_index: HashMap<String, usize> = HashMap::new();
    for row in &resource_rows {
        let product: String = row.try_get("productType").map_err(read_failed)?;
        let Some(product) = usage_product_type(&product) else {
            continue;
        };
        let id: String = row.try_get("primaryEntityId").map_err(read_failed)?;
        let entity_type: Option<String> = row.try_get("primaryEntityType").map_err(read_failed)?;
        let entity_type = entity_type.filter(|kind| !kind.is_empty());
        let retention: Option<i32> = row.try_get("retentionInDays").map_err(read_failed)?;
        let amounts = signal_amounts(
            product,
            &read_sums(row).map_err(read_failed)?,
            is_cost_included,
        );
        let index = match resource_index.get(&id) {
            Some(index) => *index,
            None => {
                resource_index.insert(id.clone(), resources.len());
                resources.push(ResourceUsage {
                    primary_entity_id: id,
                    primary_entity_type: entity_type.clone(),
                    totals: UsageTotals::new(is_cost_included),
                    retentions: BTreeMap::new(),
                });
                resources.len() - 1
            }
        };
        let Some(resource) = resources.get_mut(index) else {
            continue;
        };
        resource.totals.add_signals(&amounts, is_cost_included);
        if resource.primary_entity_type.is_none() {
            resource.primary_entity_type = entity_type;
        }
        if let Some(days) = retention.map(i64::from).filter(|days| *days > 0) {
            resource.retentions.insert(product, days);
        }
    }

    let service = build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    );
    let named: Vec<(&str, Option<&str>)> = resources
        .iter()
        .map(|resource| {
            let kind = resource.primary_entity_type.as_deref();
            (resource.primary_entity_id.as_str(), kind)
        })
        .collect();
    let names = resource_names(&service, pool, project_id, &named, name_props).await;
    resources.sort_by(|first, second| {
        second
            .totals
            .total
            .data_ingested_in_gb
            .partial_cmp(&first.totals.total.data_ingested_in_gb)
            .unwrap_or(Ordering::Equal)
            .then_with(|| first.primary_entity_id.cmp(&second.primary_entity_id))
    });

    let mut answer = Map::new();
    answer.insert(
        "startDay".to_string(),
        Value::String(day_name(window.start)),
    );
    answer.insert("endDay".to_string(), Value::String(day_name(window.last)));
    answer.insert("isCostIncluded".to_string(), Value::Bool(is_cost_included));
    answer.insert("total".to_string(), summary.total.to_json());
    answer.insert("byProduct".to_string(), summary.by_product_json());
    answer.insert(
        "days".to_string(),
        Value::Array(
            days.iter()
                .map(|(day, totals)| {
                    let mut entry = Map::new();
                    entry.insert("day".to_string(), Value::String(day.clone()));
                    entry.insert("byProduct".to_string(), totals.by_product_json());
                    entry.insert("total".to_string(), totals.total.to_json());
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    answer.insert(
        "resources".to_string(),
        Value::Array(
            resources
                .iter()
                .map(|resource| {
                    let (retention, session_replay) = retention_of(&resource.retentions);
                    let mut entry = Map::new();
                    entry.insert(
                        "primaryEntityId".to_string(),
                        Value::String(resource.primary_entity_id.clone()),
                    );
                    entry.insert(
                        "primaryEntityType".to_string(),
                        resource
                            .primary_entity_type
                            .clone()
                            .map_or(Value::Null, Value::String),
                    );
                    entry.insert(
                        "name".to_string(),
                        names
                            .get(&resource.primary_entity_id)
                            .cloned()
                            .map_or(Value::Null, Value::String),
                    );
                    entry.insert("byProduct".to_string(), resource.totals.by_product_json());
                    entry.insert("total".to_string(), resource.totals.total.to_json());
                    entry.insert(
                        "retentionInDays".to_string(),
                        retention.map_or(Value::Null, Value::from),
                    );
                    entry.insert(
                        "sessionReplayRetentionInDays".to_string(),
                        session_replay.map_or(Value::Null, Value::from),
                    );
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    answer.insert(
        "latestDay".to_string(),
        latest_day
            .filter(|day| !day.is_empty())
            .map_or(Value::Null, Value::String),
    );
    Ok(Value::Object(answer))
}

/// The name of each resource that has one the reader may see, by id
/// (`TelemetryUsageResourceNames.resolve`), of `resources`: each an id and
/// the kind its usage was counted for. Each kind is read as `props`
/// reads it: a kind they may not read stays unnamed, and so does one whose
/// read fails - the usage is still worth showing. The unattributed bucket
/// (its id the project's) has no row to name it.
pub async fn resource_names(
    service: &PgService,
    pool: &sqlx::PgPool,
    project_id: Uuid,
    resources: &[(&str, Option<&str>)],
    props: &InteractionProps,
) -> HashMap<String, String> {
    let project = project_id.to_string();
    let mut ids_by_type: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for (id, kind) in resources {
        let kind = kind.unwrap_or("OpenTelemetry");
        let Some((kind, _, _)) = RESOURCE_NAME_SOURCES
            .iter()
            .find(|(source, _, _)| *source == kind)
        else {
            continue;
        };
        let id = id.to_ascii_lowercase();
        if !is_uuid_text(&id) || id == project {
            continue;
        }
        let ids = ids_by_type.entry(kind).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut names = HashMap::new();
    if ids_by_type.is_empty() {
        return names;
    }
    let enriched = match enrich_props_for_project(pool, props, &project).await {
        Ok(enriched) => enriched,
        Err(error) => {
            tracing::debug!(%error, "Telemetry usage: could not read who names the resources.");
            return names;
        }
    };
    for (kind, ids) in ids_by_type {
        let Some((_, table_name, name_fields)) = RESOURCE_NAME_SOURCES
            .iter()
            .find(|(source, _, _)| *source == kind)
        else {
            continue;
        };
        let Some(table) = find_table(table_name) else {
            continue;
        };
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            serde_json::json!({ "_type": "Includes", "value": ids }),
        );
        query.insert("projectId".to_string(), Value::String(project.clone()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        for field in *name_fields {
            select.insert((*field).to_string(), Value::Bool(true));
        }
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &enriched,
                false,
            )
            .await;
        match found {
            Ok(found) => {
                for row in found.rows {
                    let (Some(id), Some(name)) = (
                        extract_row_uuid(row.get("_id")),
                        read_name(&row, name_fields),
                    ) else {
                        continue;
                    };
                    names.insert(id, name);
                }
            }
            Err(error) => {
                tracing::debug!(
                    %error,
                    "Telemetry usage: could not name the {kind} resources of project {project}."
                );
            }
        }
    }
    names
}

/// The first of `fields` a record has text in (`readName`).
fn read_name(row: &Map<String, Value>, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|field| {
        let text = match row.get(*field)? {
            Value::String(text) => js::trim(text).to_string(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    })
}

/// One project's usage in the instance's list
/// (`TelemetryProjectUsageSummary`).
#[derive(Debug, Clone, PartialEq)]
struct ProjectUsage {
    project_id: String,
    project_name: Option<String>,
    totals: UsageTotals,
}

/// What the instance's list is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSort {
    /// Every signal together.
    Total,
    /// The project's name, as people read it.
    Name,
    /// One signal's GB.
    Signal(&'static str),
}

/// What `sortBy` names, if the list can be sorted by it
/// (`isTelemetryProjectUsageSortBy`).
pub fn project_sort(value: &str) -> Option<ProjectSort> {
    match value {
        "total" => Some(ProjectSort::Total),
        "name" => Some(ProjectSort::Name),
        _ => TELEMETRY_USAGE_SIGNALS
            .iter()
            .copied()
            .find(|signal| *signal == value)
            .map(ProjectSort::Signal),
    }
}

/// Ascending order by what the list is sorted by
/// (`TelemetryUsageReads.compareProjects`): names as `localeCompare` with
/// base sensitivity orders them where only their case differs.
fn compare_projects(first: &ProjectUsage, second: &ProjectUsage, sort: ProjectSort) -> Ordering {
    let by_gb = |first: f64, second: f64| first.partial_cmp(&second).unwrap_or(Ordering::Equal);
    match sort {
        ProjectSort::Name => {
            let name = |project: &ProjectUsage| {
                project.project_name.as_deref().unwrap_or("").to_lowercase()
            };
            name(first).cmp(&name(second))
        }
        ProjectSort::Total => by_gb(
            first.totals.total.data_ingested_in_gb,
            second.totals.total.data_ingested_in_gb,
        ),
        ProjectSort::Signal(signal) => {
            by_gb(first.totals.gb_of(signal), second.totals.gb_of(signal))
        }
    }
}

/// Every project's usage in a window, a page of them in the order asked for
/// (`TelemetryUsageReads.getUsageByProject`).
async fn usage_by_project(
    pool: &sqlx::PgPool,
    window: &UsageWindow,
    is_cost_included: bool,
    sort: ProjectSort,
    is_ascending: bool,
    skip: u64,
    limit: u64,
) -> Result<Value, DomainError> {
    let sums = signal_sums_sql("u.");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT u."projectId"::text AS "projectId", p."name" AS "projectName", u."productType" AS "productType", {sums} FROM "TelemetryUsageBilling" u INNER JOIN "Project" p ON p."_id" = u."projectId" AND p."deletedAt" IS NULL WHERE u."createdAt" >= $1 AND u."createdAt" < $2 AND u."deletedAt" IS NULL GROUP BY 1, 2, 3"#
    )))
    .bind(window.start_at())
    .bind(window.end_at())
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;

    let mut instance = UsageTotals::new(is_cost_included);
    let mut projects: Vec<ProjectUsage> = Vec::new();
    let mut project_index: HashMap<String, usize> = HashMap::new();
    for row in &rows {
        let product: String = row.try_get("productType").map_err(read_failed)?;
        let Some(product) = usage_product_type(&product) else {
            continue;
        };
        let project_id: String = row.try_get("projectId").map_err(read_failed)?;
        let project_name: Option<String> = row.try_get("projectName").map_err(read_failed)?;
        let amounts = signal_amounts(
            product,
            &read_sums(row).map_err(read_failed)?,
            is_cost_included,
        );
        let index = match project_index.get(&project_id) {
            Some(index) => *index,
            None => {
                project_index.insert(project_id.clone(), projects.len());
                projects.push(ProjectUsage {
                    project_id,
                    project_name: project_name.filter(|name| !name.is_empty()),
                    totals: UsageTotals::new(is_cost_included),
                });
                projects.len() - 1
            }
        };
        if let Some(project) = projects.get_mut(index) {
            project.totals.add_signals(&amounts, is_cost_included);
        }
        instance.add_signals(&amounts, is_cost_included);
    }
    // Ties, and the name order's own, by id, so a page never reshuffles.
    projects.sort_by(|first, second| {
        let order = compare_projects(first, second, sort);
        let order = if is_ascending { order } else { order.reverse() };
        order.then_with(|| first.project_id.cmp(&second.project_id))
    });
    let count = projects.len();
    let page: Vec<Value> = projects
        .iter()
        .skip(usize::try_from(skip).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|project| {
            let mut entry = Map::new();
            entry.insert(
                "projectId".to_string(),
                Value::String(project.project_id.clone()),
            );
            entry.insert(
                "projectName".to_string(),
                project
                    .project_name
                    .clone()
                    .map_or(Value::Null, Value::String),
            );
            entry.insert("byProduct".to_string(), project.totals.by_product_json());
            entry.insert("total".to_string(), project.totals.total.to_json());
            Value::Object(entry)
        })
        .collect();

    let mut answer = Map::new();
    answer.insert(
        "startDay".to_string(),
        Value::String(day_name(window.start)),
    );
    answer.insert("endDay".to_string(), Value::String(day_name(window.last)));
    answer.insert("isCostIncluded".to_string(), Value::Bool(is_cost_included));
    answer.insert("total".to_string(), instance.total.to_json());
    answer.insert("byProduct".to_string(), instance.by_product_json());
    answer.insert("projects".to_string(), Value::Array(page));
    answer.insert("count".to_string(), Value::from(count));
    answer.insert("skip".to_string(), Value::from(skip));
    answer.insert("limit".to_string(), Value::from(limit));
    Ok(Value::Object(answer))
}

// ============================================================================
// Who reads it (TelemetryUsageAPI)
// ============================================================================

/// Whether the caller themself holds one of `accepted` across the whole
/// project, a block on any of them - with labels or without - refusing it
/// (`CallerPermission.holdsAnyOf` with `projectWideOnly` and
/// `labelledBlocksRefuse`). A project whose SSO the session has not met is
/// weighed with its own rows alone.
fn holds_project_wide(props: &InteractionProps, project_id: &str, accepted: &[&str]) -> bool {
    let access = props.tenant_access(project_id);
    let rows = access
        .map(|access| access.permissions.clone())
        .unwrap_or_default();
    let global = props
        .user_global_access_permission
        .as_ref()
        .filter(|_| !access.is_some_and(|access| access.is_sso_sign_in_awaited))
        .map(|global| global.global_permissions.clone())
        .unwrap_or_default();
    let held = HeldPermissions::from_rows(&rows, &global);
    let is_blocked = accepted.iter().any(|permission| {
        held.blocked.contains(*permission) || held.blocked_for_some_labels.contains(*permission)
    });
    !is_blocked
        && accepted
            .iter()
            .any(|permission| held.allowed_project_wide.contains(*permission))
}

/// Whether the caller reads how much telemetry the project sent
/// (`canReadProjectTelemetryUsage`): a master admin does.
pub fn can_read_project_telemetry_usage(props: &InteractionProps, project_id: &str) -> bool {
    props.is_master_admin
        || holds_project_wide(props, project_id, PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS)
}

/// Whether the caller reads what it cost (`canReadProjectTelemetryUsageCost`):
/// only where billing is on.
pub fn can_read_project_telemetry_usage_cost(
    props: &InteractionProps,
    project_id: &str,
    is_billing_enabled: bool,
) -> bool {
    is_billing_enabled
        && (props.is_master_admin
            || holds_project_wide(props, project_id, PROJECT_USAGE_READ_PERMISSIONS))
}

/// The store the usage is read from.
fn pool(state: &CoreDomainState) -> Result<&sqlx::PgPool, DomainError> {
    state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Telemetry usage is kept in the database, which this server is not connected to."
                .to_string(),
        )
    })
}

/// The project a caller asks about: their own, as its member or one of its
/// API keys (`assertAuthenticatedProjectPrincipal`), or - for a master
/// admin - any the request names (`assertTenantScoped`).
pub(crate) fn caller_project(props: &InteractionProps) -> Result<Uuid, DomainError> {
    let project_id = if props.is_master_admin {
        assert_tenant_scoped(props)?
    } else {
        assert_credentials_present(props)?;
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
        assert_authenticated_project_principal(props, &project_id)?;
        project_id
    };
    Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("The project id is not a valid id.".to_string()))
}

async fn get_project_usage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query.clone(), None).await?;
    // UserMiddleware.requireUserAuthentication: nobody signed in.
    assert_credentials_present(&props)?;
    let project_id = caller_project(&props)?;
    let project = project_id.to_string();
    if !can_read_project_telemetry_usage(&props, &project) {
        return Err(DomainError::NotAuthorized(
            TELEMETRY_USAGE_READ_REFUSAL.to_string(),
        ));
    }
    let window = read_window(&query)?;
    let is_cost_included =
        can_read_project_telemetry_usage_cost(&props, &project, state.config.billing_enabled);
    let pool = pool(&state)?;
    let summary =
        project_usage(&state, pool, project_id, &window, is_cost_included, &props).await?;
    Ok(Json(summary))
}

async fn get_admin_projects_usage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query.clone(), None).await?;
    assert_master_admin(&props)?;
    let window = read_window(&query)?;
    let sort_by = match query_text(&query, "sortBy") {
        "" => "total",
        given => given,
    };
    let sort = project_sort(sort_by).ok_or_else(|| DomainError::BadData(sort_by_refusal()))?;
    let sort_order = match query_text(&query, "sortOrder") {
        "" if sort == ProjectSort::Name => "asc",
        "" => "desc",
        given => given,
    };
    if sort_order != "asc" && sort_order != "desc" {
        return Err(DomainError::BadData(
            "sortOrder must be asc or desc.".to_string(),
        ));
    }
    let limit = read_whole_number(&query, "limit", TELEMETRY_USAGE_DEFAULT_PROJECTS_PAGE_SIZE)?;
    if !(1..=TELEMETRY_USAGE_MAX_PROJECTS_PAGE_SIZE).contains(&limit) {
        return Err(DomainError::BadData(format!(
            "limit must be from 1 to {TELEMETRY_USAGE_MAX_PROJECTS_PAGE_SIZE}."
        )));
    }
    let skip = read_whole_number(&query, "skip", 0)?;
    let pool = pool(&state)?;
    let page = usage_by_project(
        pool,
        &window,
        state.config.billing_enabled,
        sort,
        sort_order == "asc",
        skip,
        limit,
    )
    .await?;
    Ok(Json(page))
}

async fn get_admin_project_usage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    // The project the path names is the one asked about, never the
    // request's own: Node reads this route's caller with the master admin's
    // check alone.
    let props = authenticate(&state, &headers, HashMap::new(), query.clone(), None).await?;
    assert_master_admin(&props)?;
    let project_id = Some(project_id.to_ascii_lowercase())
        .filter(|id| is_uuid_text(id))
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DomainError::BadData("projectId must be a project's ID.".to_string()))?;
    let window = read_window(&query)?;
    let pool = pool(&state)?;
    let exists: Option<i32> =
        sqlx::query_scalar(r#"SELECT 1 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(read_failed)?;
    if exists.is_none() {
        return Err(DomainError::NotFound("Project not found.".to_string()));
    }
    let summary = project_usage(
        &state,
        pool,
        project_id,
        &window,
        state.config.billing_enabled,
        &InteractionProps::root(),
    )
    .await?;
    Ok(Json(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
    }

    #[test]
    fn a_day_is_four_two_and_two_digits_the_calendar_has() {
        assert_eq!(parse_usage_day(" 2026-02-28 "), day("2026-02-28"));
        assert_eq!(parse_usage_day("2024-02-29"), day("2024-02-29"));
        for refused in [
            "2026-02-30",
            "2026-13-01",
            "2026-00-10",
            "2026-1-01",
            "26-01-01",
            "0099-01-01",
            "2026/01/01",
            "2026-01-01T00:00:00Z",
            "",
            "２０２６-01-01",
        ] {
            assert_eq!(parse_usage_day(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_range_is_both_days_and_at_most_three_years() {
        let window = usage_window("2026-01-30", "2026-02-02");
        assert_eq!(
            window.as_ref().map(|window| window.day_names()),
            Ok(vec![
                "2026-01-30".to_string(),
                "2026-01-31".to_string(),
                "2026-02-01".to_string(),
                "2026-02-02".to_string(),
            ])
        );
        assert_eq!(window.map(|window| window.days), Ok(4));
        assert_eq!(
            usage_window("2026-01-01", ""),
            Err("startDay and endDay are required, as days written YYYY-MM-DD.".to_string())
        );
        assert_eq!(
            usage_window("2026-01-02", "2026-01-01"),
            Err("startDay must not be after endDay.".to_string())
        );
        assert!(usage_window("2023-01-03", "2026-01-01").map(|window| window.days) == Ok(1095));
        assert_eq!(
            usage_window("2023-01-02", "2026-01-01"),
            Err("A range can be at most 1095 days long.".to_string())
        );
    }

    #[test]
    fn the_exceptions_of_traces_and_logs_are_shown_apart() {
        let sums = ProductSums {
            data_ingested_in_gb: 1.5,
            total_cost_in_usd: 0.1875,
            exception_data_ingested_in_gb: 0.5,
            exception_cost_in_usd: 0.0625,
        };
        assert_eq!(
            signal_amounts(TRACES, &sums, true),
            vec![
                (
                    TRACES,
                    UsageAmount {
                        data_ingested_in_gb: 1.5,
                        total_cost_in_usd: Some(0.1875)
                    }
                ),
                (
                    EXCEPTIONS_SIGNAL,
                    UsageAmount {
                        data_ingested_in_gb: 0.5,
                        total_cost_in_usd: Some(0.0625)
                    }
                ),
            ]
        );
        // Nothing but exceptions: the product's own is left out.
        let only_exceptions = ProductSums {
            data_ingested_in_gb: 0.0,
            total_cost_in_usd: 0.0,
            ..sums
        };
        assert_eq!(
            signal_amounts(LOGS, &only_exceptions, false),
            vec![(
                EXCEPTIONS_SIGNAL,
                UsageAmount {
                    data_ingested_in_gb: 0.5,
                    total_cost_in_usd: None
                }
            )]
        );
        // Any other product keeps what it says, exceptions or not.
        assert_eq!(
            signal_amounts(METRICS, &sums, false),
            vec![(
                METRICS,
                UsageAmount {
                    data_ingested_in_gb: 1.5,
                    total_cost_in_usd: None
                }
            )]
        );
    }

    #[test]
    fn a_cost_is_summed_only_where_both_carry_one() {
        let with = UsageAmount::empty(true).plus(UsageAmount {
            data_ingested_in_gb: 2.0,
            total_cost_in_usd: Some(0.5),
        });
        assert_eq!(
            with.to_json(),
            serde_json::json!({ "dataIngestedInGB": 2, "totalCostInUSD": 0.5 })
        );
        let without = UsageAmount::empty(false).plus(with);
        assert_eq!(
            without.to_json(),
            serde_json::json!({ "dataIngestedInGB": 2 })
        );
    }

    #[test]
    fn retention_is_the_longest_but_session_replays_own() {
        let retentions = BTreeMap::from([(TRACES, 15), (LOGS, 30), (SESSION_REPLAY, 45)]);
        assert_eq!(retention_of(&retentions), (Some(30), Some(45)));
        let only_replays = BTreeMap::from([(SESSION_REPLAY, 45)]);
        assert_eq!(retention_of(&only_replays), (None, Some(45)));
        assert_eq!(retention_of(&BTreeMap::new()), (None, None));
    }

    #[test]
    fn the_list_sorts_by_total_name_or_a_signal() {
        assert_eq!(project_sort("total"), Some(ProjectSort::Total));
        assert_eq!(project_sort("name"), Some(ProjectSort::Name));
        assert_eq!(
            project_sort("Session Replay"),
            Some(ProjectSort::Signal(SESSION_REPLAY))
        );
        assert_eq!(
            project_sort("Exceptions"),
            Some(ProjectSort::Signal(EXCEPTIONS_SIGNAL))
        );
        assert_eq!(project_sort("Active Monitoring"), None);
        assert_eq!(
            sort_by_refusal(),
            "sortBy must be total, name or one of the signals (Logs, Metrics, Traces, Exceptions, Profiles, Session Replay, Security Events)."
        );
    }

    #[test]
    fn a_whole_number_is_digits_alone() {
        let query = HashMap::from([
            ("skip".to_string(), "20".to_string()),
            ("limit".to_string(), "-1".to_string()),
            ("big".to_string(), "99999999999999999999999".to_string()),
        ]);
        assert_eq!(read_whole_number(&query, "skip", 0).ok(), Some(20));
        assert_eq!(read_whole_number(&query, "absent", 7).ok(), Some(7));
        assert_eq!(read_whole_number(&query, "big", 0).ok(), Some(u64::MAX));
        assert!(matches!(
            read_whole_number(&query, "limit", 50),
            Err(DomainError::BadData(message)) if message == "limit must be a whole number."
        ));
        assert!(matches!(
            read_failed(sqlx::Error::RowNotFound),
            DomainError::Internal(ref msg) if msg.contains("reading telemetry usage")
        ));
    }
}
