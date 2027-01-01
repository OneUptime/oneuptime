//! What the log and trace scrub rule lists ask of the server beside the rules themselves:
//!
//! - `POST /api/telemetry/scrub-rule-value-counts` (Node's `ScrubRuleValueCountsAPI`): how many
//!   values each rule of a page changed in the last week, and in which services and versions, as
//!   the ingest counted them, and which of the rules were for a service that is deleted now;
//! - `POST /api/telemetry/scrub-rules-hiding-addresses` (`ScrubRuleAddressesAPI`): the IP Address
//!   rules that keep Security Events from naming the address an attack came from;
//! - `POST /api/telemetry/scrub-rule-hash-instead`: switches one of them to Hash, so people read a
//!   token and Security Events still names the address behind it.
//!
//! The rules are read, and the switch made, with the permissions of the person asking: each kind
//! of rule has its own. Whether Security Events reads a project's logs or spans is a fact about
//! the project, read as OneUptime.

use crate::caller_guard::{CallerGuard, Check, Model, Permissions};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::service_map_details::{
    ok, read_body, request_id_of, server_failure, thrown, wire_answer, PROJECT_NOT_FOUND,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use ou_base_api::router::route_error_answer;
use ou_db_ch::statement::{format_clickhouse_datetime, ParamOptions};
use ou_db_ch::{
    ChParamType, ClickHouseClient, ClickHouseError, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use ou_telemetry::otlp_codec::TABLE_SCRUB_RULE_VALUE_COUNT_V1;
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The days a list counts over (`SCRUB_RULE_VALUE_COUNT_DAYS`).
pub const COUNT_DAYS: i64 = 7;

/// The most rules one request counts (`MAX_SCRUB_RULES_PER_COUNT_REQUEST`).
pub const MAX_RULES_PER_REQUEST: usize = 100;

/// The most rules of a kind a project keeps that are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// The longest a rule's description may be, in UTF-16 units.
const MAX_DESCRIPTION_LENGTH: usize = 500;

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read the project's scrub rules.";

/// What a server whose database service has none of the tables' checks answers.
const NO_SERVICE: &str = "This server cannot save scrub rules.";

/// Who may ask anything here: a person of the project.
static CALLER: CallerGuard = CallerGuard::thrown(&[Check::SignedIn, Check::Member]);

/// Who may read either kind of rule (`SCRUB_RULES_HIDING_ADDRESSES_PERMISSIONS`).
const READ_EITHER_KIND: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "ReadProjectLogScrubRule",
    "ReadProjectTraceScrubRule",
];

static READS_EITHER_KIND: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Listed(READ_EITHER_KIND),
    "You do not have permission to read scrub rules, so OneUptime does not say which of them hide addresses from Security Events.",
)]);

static READS_LOG_RULES: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Of(Model::Table("LogScrubRule"), DatabaseRequestType::Read),
    "You do not have permission to read log scrub rules, so OneUptime does not say how many values they changed.",
)]);

static READS_TRACE_RULES: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Of(Model::Table("TraceScrubRule"), DatabaseRequestType::Read),
    "You do not have permission to read trace scrub rules, so OneUptime does not say how many values they changed.",
)]);

static EDITS_LOG_RULES: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Of(Model::Table("LogScrubRule"), DatabaseRequestType::Update),
    "You do not have permission to edit log scrub rules, so this rule cannot be switched to Hash. Ask a Project Owner or Project Admin, or for Edit Project Log Scrub Rule.",
)]);

static EDITS_TRACE_RULES: CallerGuard = CallerGuard::thrown(&[Check::Permitted(
    Permissions::Of(Model::Table("TraceScrubRule"), DatabaseRequestType::Update),
    "You do not have permission to edit trace scrub rules, so this rule cannot be switched to Hash. Ask a Project Owner or Project Admin, or for Edit Project Trace Scrub Rule.",
)]);

/// A kind of scrub rule: a log line's, or a span's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSignal {
    /// `LogScrubRule`.
    Log,
    /// `TraceScrubRule`.
    Trace,
}

impl RuleSignal {
    fn read(body: &Value) -> Option<Self> {
        match body.get("signal")?.as_str()? {
            "log" => Some(Self::Log),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    const fn table_name(self) -> &'static str {
        match self {
            Self::Log => "LogScrubRule",
            Self::Trace => "TraceScrubRule",
        }
    }

    pub(crate) fn table(self) -> Result<&'static PgTableDescriptor, DbError> {
        find_table(self.table_name())
            .ok_or_else(|| DbError::Database(format!("Unknown table: {}", self.table_name())))
    }

    /// Who may read rules of the kind.
    fn readers(self) -> &'static CallerGuard {
        match self {
            Self::Log => &READS_LOG_RULES,
            Self::Trace => &READS_TRACE_RULES,
        }
    }

    /// Who may edit them.
    fn editors(self) -> &'static CallerGuard {
        match self {
            Self::Log => &EDITS_LOG_RULES,
            Self::Trace => &EDITS_TRACE_RULES,
        }
    }

    /// Whether a rule over `fields` hides a part of the record Security Events reads an address
    /// from: a log line's body or attributes, a span's attributes. Fields left empty are the
    /// kind's default, every field, and ones the ingest does not know reach nothing.
    fn hides_where_addresses_are_read(self, fields: &str) -> bool {
        let reach: &[&str] = match self {
            Self::Log => &["", "both", "body", "attributes"],
            Self::Trace => &["", "all", "attributes"],
        };
        reach.contains(&fields.trim())
    }
}

/// A request of a person of the project, past the checks every route here makes.
pub(crate) struct Asked {
    pub(crate) body: Value,
    pub(crate) props: InteractionProps,
    pub(crate) project_id: String,
}

impl Asked {
    pub(crate) async fn read(
        state: &PlatformDomainState,
        headers: &RequestHeaders,
        body: &Bytes,
    ) -> Result<Self, Response> {
        let body = read_body(body)?;
        refuse(&CALLER, state, headers, &body).await?;
        let props = headers
            .props()
            .map_err(IntoResponse::into_response)?
            .clone();
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| thrown(ExceptionCode::BadDataException, PROJECT_NOT_FOUND))?;
        Ok(Self {
            body,
            props,
            project_id,
        })
    }
}

/// Refused unless the caller passes `checks`.
async fn refuse(
    checks: &CallerGuard,
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Result<(), Response> {
    let no_params = HashMap::new();
    let refused = checks.refuse_caller_with_state(state, headers, &no_params, body);
    refused.await.map_or(Ok(()), Err)
}

pub(crate) fn failed(error: &DbError, headers: &RequestHeaders) -> Response {
    wire_answer(route_error_answer(error, request_id_of(headers)))
}

fn answered(answer: Result<Response, Response>) -> Response {
    answer.unwrap_or_else(|refused| refused)
}

/// A text column's value, `""` for an empty one.
fn text<'a>(row: &'a PgRow, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

/// `text`, when it writes an id.
fn uuid_text(text: &str) -> Option<String> {
    let text = text.trim();
    (text.len() == 36 && Uuid::try_parse(text).is_ok()).then(|| text.to_lowercase())
}

// ============================================================================
// POST /telemetry/scrub-rule-value-counts
// ============================================================================

/// How many values a rule changed in one service's version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceValueCount {
    /// The service's id, `""` for records stored under none.
    pub service_id: String,
    /// Its name, `""` when the person may not read it, or it is gone.
    pub service_name: String,
    /// The version the records named, `""` when they named none.
    pub service_version: String,
    /// The values changed.
    pub value_count: u64,
    /// When the last one was, `""` when it is not known.
    pub last_changed_at: String,
}

/// How many values a rule changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleValueCount {
    /// The rule's id.
    pub scrub_rule_id: String,
    /// The values changed, in every service.
    pub value_count: u64,
    /// When the last one was, `""` when it is not known.
    pub last_changed_at: String,
    /// Where, the most first.
    pub services: Vec<ServiceValueCount>,
}

/// A rule that is for one service, which was deleted since. It reads the telemetry that still
/// arrives under the service's name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuleOfDeletedService {
    /// The rule's id.
    scrub_rule_id: String,
    /// The name.
    service_name: String,
}

/// Those of the rules `rule_ids` of the project whose service is deleted.
async fn rules_of_deleted_services(
    pool: &PgPool,
    project_id: &str,
    signal: RuleSignal,
    rule_ids: &[String],
) -> Result<Vec<RuleOfDeletedService>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id"::text, "deletedServiceName" FROM "{}"
            WHERE "projectId" = $1::uuid AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL
              AND "deletedServiceName" IS NOT NULL
            ORDER BY "sortOrder", "_id""#,
        signal.table_name()
    );
    let rules: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(rule_ids)
        .fetch_all(pool)
        .await?;
    Ok(rules
        .into_iter()
        .map(|(scrub_rule_id, service_name)| RuleOfDeletedService {
            scrub_rule_id,
            service_name,
        })
        .collect())
}

/// The rules a request asks about, each once (`readScrubRuleValueCountsRequest`); `None` for a
/// request that names no kind of rule.
pub fn counts_asked(body: &Value) -> Option<(RuleSignal, Vec<String>)> {
    let signal = RuleSignal::read(body)?;
    let mut seen = HashSet::new();
    let ids = body
        .get("scrubRuleIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(uuid_text)
        .filter(|id| seen.insert(id.clone()))
        .take(MAX_RULES_PER_REQUEST)
        .collect();
    Some((signal, ids))
}

/// Each rule's values changed since `since`, by service and version, the most first
/// (`ScrubRuleValueCountService.toReadStatement`).
pub fn counts_statement(
    database: &str,
    project_id: &str,
    rule_ids: &[String],
    since: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT scrubRuleId AS readRuleId, serviceId AS readServiceId, serviceVersion AS readServiceVersion, toString(sum(valueCount)) AS readValueCount, toString(max(lastChangedAt)) AS readLastChangedAt FROM ",
    );
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(TABLE_SCRUB_RULE_VALUE_COUNT_V1);
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND scrubRuleId IN ");
    statement.push_text_array_param(rule_ids, ParamOptions::plain());
    statement.push_sql(" AND hour >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(since));
    statement.push_sql(
        " GROUP BY scrubRuleId, serviceId, serviceVersion ORDER BY sum(valueCount) DESC, serviceId, serviceVersion LIMIT 10000",
    );
    statement
}

/// The read stops, and nothing is said of any rule, past fifteen seconds.
fn counts_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(15),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// A time ClickHouse wrote, as ISO 8601 writes it; `""` for none.
fn iso_time(text: &str) -> String {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .map(|time| time.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// Each rule's count, from the rows of its services and versions (`foldScrubRuleValueCounts`).
/// A rule with none changed nothing.
pub fn fold_counts(rows: &[Value], names: &HashMap<String, String>) -> Vec<RuleValueCount> {
    let mut rules: Vec<RuleValueCount> = Vec::new();
    for row in rows {
        let read = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or_default();
        let rule_id = read("readRuleId").to_lowercase();
        let service = ServiceValueCount {
            service_id: read("readServiceId").to_string(),
            service_name: names
                .get(&read("readServiceId").to_lowercase())
                .cloned()
                .unwrap_or_default(),
            service_version: read("readServiceVersion").to_string(),
            value_count: read("readValueCount").parse().unwrap_or_default(),
            last_changed_at: iso_time(read("readLastChangedAt")),
        };
        let rule = match rules
            .iter_mut()
            .position(|rule| rule.scrub_rule_id == rule_id)
        {
            Some(index) => rules.get_mut(index),
            None => {
                rules.push(RuleValueCount {
                    scrub_rule_id: rule_id,
                    value_count: 0,
                    last_changed_at: String::new(),
                    services: Vec::new(),
                });
                rules.last_mut()
            }
        };
        let Some(rule) = rule else { continue };
        rule.value_count = rule.value_count.saturating_add(service.value_count);
        if service.last_changed_at > rule.last_changed_at {
            rule.last_changed_at.clone_from(&service.last_changed_at);
        }
        rule.services.push(service);
    }
    for rule in &mut rules {
        rule.services
            .sort_by_key(|service| std::cmp::Reverse(service.value_count));
    }
    rules
}

/// The names of the services of `rows` the person may read, by id. Someone who may read none sees
/// their counts without a name.
async fn service_names(
    service: &PgService,
    asked: &Asked,
    rows: &[Value],
) -> HashMap<String, String> {
    let ids: HashSet<String> = rows
        .iter()
        .filter_map(|row| row.get("readServiceId")?.as_str())
        .filter_map(uuid_text)
        .collect();
    let Some(table) = find_table("Service").filter(|_| !ids.is_empty()) else {
        return HashMap::new();
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(asked.project_id));
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let select = selecting(&["_id", "name"]);
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            limit,
            &asked.props,
            false,
        )
        .await;
    match found {
        Ok(found) => found
            .rows
            .iter()
            .filter(|row| !text(row, "name").is_empty())
            .map(|row| {
                (
                    text(row, "_id").to_lowercase(),
                    text(row, "name").to_string(),
                )
            })
            .collect(),
        Err(error) => {
            tracing::debug!(%error, "scrub rule counts: the services are not named for this person");
            HashMap::new()
        }
    }
}

fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

async fn read_counts(
    client: Option<&ClickHouseClient>,
    project_id: &str,
    rule_ids: &[String],
    since: DateTime<Utc>,
) -> Result<Vec<Value>, ClickHouseError> {
    let client = client.ok_or_else(|| {
        ClickHouseError::Http("this server has no ClickHouse database".to_string())
    })?;
    let statement = counts_statement(client.database(), project_id, rule_ids, since);
    client
        .query_statement_json_values(&statement, &counts_settings())
        .await
}

/// `POST /telemetry/scrub-rule-value-counts`.
pub async fn post_scrub_rule_value_counts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    answered(value_counts(&state, &headers, &body).await)
}

async fn value_counts(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<Response, Response> {
    let asked = Asked::read(state, headers, body).await?;
    let (signal, rule_ids) = counts_asked(&asked.body).ok_or_else(|| {
        thrown(
            ExceptionCode::BadDataException,
            "Say which scrub rules to count: signal \"log\" or \"trace\", and their ids.",
        )
    })?;
    refuse(signal.readers(), state, headers, &asked.body).await?;
    let of_deleted_services = match state.store.pg_pool() {
        Some(pool) => rules_of_deleted_services(pool, &asked.project_id, signal, &rule_ids)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(project_id = %asked.project_id, %error, "the scrub rules of deleted services could not be read");
                Vec::new()
            }),
        None => Vec::new(),
    };
    let since = Utc::now() - Duration::days(COUNT_DAYS);
    let answer = |is_checked: bool, rules: Vec<RuleValueCount>| {
        ok(json!({
            "since": since.to_rfc3339_opts(SecondsFormat::Millis, true),
            "days": COUNT_DAYS,
            "isChecked": is_checked,
            "rules": rules,
            "rulesOfDeletedServices": of_deleted_services,
        }))
    };
    if rule_ids.is_empty() {
        return Ok(answer(true, Vec::new()));
    }
    let client = state.store.clickhouse_client();
    let rows = match read_counts(client, &asked.project_id, &rule_ids, since).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(project_id = %asked.project_id, %error, "scrub rule counts could not be read");
            return Ok(answer(false, Vec::new()));
        }
    };
    let names = match state.store.pg_pool() {
        Some(pool) => service_names(&dashboard_pg_service(pool, state), &asked, &rows).await,
        None => HashMap::new(),
    };
    Ok(answer(true, fold_counts(&rows, &names)))
}

// ============================================================================
// POST /telemetry/scrub-rules-hiding-addresses
// ============================================================================

/// A rule that keeps Security Events from naming the addresses it hides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HidingRule {
    /// Its kind.
    pub signal: RuleSignal,
    /// Its id.
    pub rule_id: String,
    /// Its name.
    pub rule_name: String,
    /// What it does with an address.
    pub scrub_action: String,
    /// The service it is for; none for every service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
}

impl HidingRule {
    fn of(signal: RuleSignal, rule: &PgRow) -> Self {
        Self {
            signal,
            rule_id: text(rule, "_id").to_lowercase(),
            rule_name: text(rule, "name").to_string(),
            scrub_action: text(rule, "scrubAction").to_string(),
            service_id: Some(text(rule, "serviceId").trim().to_lowercase())
                .filter(|id| !id.is_empty()),
        }
    }
}

/// Whether a rule keeps Security Events from naming an address (`isScrubRuleHidingAddresses`): an
/// IP Address rule that redacts or masks a part of the record the address is read from. Hash keeps
/// the address for Security Events, and an action the ingest does not know redacts.
pub fn hides_addresses(signal: RuleSignal, rule: &PgRow) -> bool {
    text(rule, "patternType").trim() == "ipAddress"
        && text(rule, "scrubAction").trim() != "hash"
        && signal.hides_where_addresses_are_read(text(rule, "fieldsToScrub"))
}

/// Whether one of Security Events' scans reads the addresses in a project's records of a kind:
/// "Your logs" reads every log line, and follows one into its request's span; the Traces source
/// reads every span.
async fn reads_addresses(
    pool: &PgPool,
    project_id: Uuid,
    signal: RuleSignal,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
                SELECT 1 FROM "SecurityLogSource"
                WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
            )
            OR ($2 AND EXISTS (
                SELECT 1 FROM "SecurityTelemetrySource"
                WHERE "projectId" = $1 AND "kind" = 'traces' AND "isEnabled" = TRUE
                  AND "deletedAt" IS NULL
            ))"#,
    )
    .bind(project_id)
    .bind(signal == RuleSignal::Trace)
    .fetch_one(pool)
    .await
}

/// The project's enabled IP Address rules of a kind the person may read, in the order the ingest
/// runs them.
async fn address_rules(
    service: &PgService,
    asked: &Asked,
    signal: RuleSignal,
) -> Result<Vec<PgRow>, DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(asked.project_id));
    query.insert("isEnabled".to_string(), json!(true));
    query.insert("patternType".to_string(), json!("ipAddress"));
    let select = selecting(&[
        "_id",
        "name",
        "patternType",
        "scrubAction",
        "fieldsToScrub",
        "serviceId",
    ]);
    let mut sort = Map::new();
    sort.insert("sortOrder".to_string(), json!("ASC"));
    let found = service
        .find_by(
            signal.table()?,
            query,
            Some(&select),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            &asked.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// `POST /telemetry/scrub-rules-hiding-addresses`.
pub async fn post_scrub_rules_hiding_addresses(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    answered(hiding_addresses(&state, &headers, &body).await)
}

async fn hiding_addresses(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<Response, Response> {
    let asked = Asked::read(state, headers, body).await?;
    refuse(&READS_EITHER_KIND, state, headers, &asked.body).await?;
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| server_failure(NO_POSTGRES, headers))?;
    let project_id = Uuid::try_parse(&asked.project_id)
        .map_err(|_| thrown(ExceptionCode::BadDataException, PROJECT_NOT_FOUND))?;
    let service = dashboard_pg_service(pool, state);
    let mut is_checked = true;
    let mut signals_read = Vec::new();
    let mut rules = Vec::new();
    for signal in [RuleSignal::Log, RuleSignal::Trace] {
        match reads_addresses(pool, project_id, signal).await {
            Ok(true) => signals_read.push(signal),
            Ok(false) => continue,
            Err(error) => {
                tracing::warn!(%project_id, ?signal, %error, "whether Security Events reads a project's records could not be read");
                is_checked = false;
                continue;
            }
        }
        match address_rules(&service, &asked, signal).await {
            Ok(saved) => rules.extend(
                saved
                    .iter()
                    .filter(|rule| hides_addresses(signal, rule))
                    .map(|rule| HidingRule::of(signal, rule)),
            ),
            // A kind of rule the person may not read says nothing to them.
            Err(DbError::NotAuthorized(_)) => {}
            Err(error) => {
                tracing::warn!(%project_id, ?signal, %error, "a project's scrub rules could not be read");
                is_checked = false;
            }
        }
    }
    Ok(ok(json!({
        "isChecked": is_checked,
        "signalsRead": signals_read,
        "rules": rules,
    })))
}

// ============================================================================
// POST /telemetry/scrub-rule-hash-instead
// ============================================================================

/// What a rule Scrub It made says of itself once it hashes, and why (`describeHashInstead`);
/// `None` for a description a person wrote, or one that says no such thing.
pub fn describe_hash_instead(description: &str, signal: RuleSignal) -> Option<String> {
    if !description.starts_with("Made by Data Security (\"Scrub it\")") {
        return None;
    }
    let until = " from now on.";
    let (start, end, fields) = [
        "It redacts every ip address in ",
        "It masks every ip address in ",
    ]
    .into_iter()
    .flat_map(|does| description.match_indices(does))
    .filter_map(|(start, does)| {
        let said = description.get(start + does.len()..)?;
        // At least one character of the fields comes first, and no full stop.
        let first = said.chars().next()?.len_utf8();
        let length = first + said.get(first..)?.find(until)?;
        let fields = said.get(..length).filter(|fields| !fields.contains('.'))?;
        Some((start, start + does.len() + length + until.len(), fields))
    })
    .min_by_key(|(start, ..)| *start)?;
    let records = match signal {
        RuleSignal::Log => "logs",
        RuleSignal::Trace => "spans",
    };
    let rewritten = format!(
        "{}It hashes every ip address in {fields} from now on, rather than redacting it: people see a token instead of the address, and Security Events, which reads these {records}, still sees the address behind it, so it can say which one to block.{}",
        description.get(..start)?,
        description.get(end..)?
    );
    if rewritten.encode_utf16().count() <= MAX_DESCRIPTION_LENGTH {
        return Some(rewritten);
    }
    let mut units = 0;
    let mut cut: String = rewritten
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units < MAX_DESCRIPTION_LENGTH
        })
        .collect();
    cut.push('…');
    Some(cut)
}

/// `POST /telemetry/scrub-rule-hash-instead`.
pub async fn post_scrub_rule_hash_instead(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    answered(hash_instead(&state, &headers, &body).await)
}

async fn hash_instead(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<Response, Response> {
    let refused = |message: &str| thrown(ExceptionCode::BadDataException, message);
    let asked = Asked::read(state, headers, body).await?;
    let signal = RuleSignal::read(&asked.body)
        .ok_or_else(|| refused("Say which scrub rule this is: signal \"log\" or \"trace\"."))?;
    let rule_id = asked
        .body
        .get("ruleId")
        .and_then(Value::as_str)
        .and_then(uuid_text)
        .and_then(|id| Uuid::try_parse(&id).ok())
        .ok_or_else(|| refused("Say which scrub rule to switch to Hash."))?;
    refuse(signal.editors(), state, headers, &asked.body).await?;
    // The rule is saved as the person edits it on its page: with the table's own checks.
    let service = state
        .hooked_service
        .as_ref()
        .ok_or_else(|| server_failure(NO_SERVICE, headers))?;
    let mut rule = switch_to_hash(service, &asked, (signal, rule_id))
        .await
        .map_err(|error| failed(&error, headers))?;
    rule.scrub_action = "hash".to_string();
    Ok(ok(json!(rule)))
}

async fn switch_to_hash(
    service: &PgService,
    asked: &Asked,
    (signal, rule_id): (RuleSignal, Uuid),
) -> Result<HidingRule, DbError> {
    let table = signal.table()?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(rule_id.to_string()));
    query.insert("projectId".to_string(), json!(asked.project_id));
    let select = selecting(&[
        "_id",
        "name",
        "description",
        "patternType",
        "scrubAction",
        "serviceId",
    ]);
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &asked.props, false)
        .await?;
    let rule = found
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| DbError::BadData("Scrub rule not found.".to_string()))?;
    if text(&rule, "patternType").trim() != "ipAddress" {
        return Err(DbError::BadData(
            "Hash Instead is for IP Address scrub rules: this rule finds something else."
                .to_string(),
        ));
    }
    if text(&rule, "scrubAction") != "hash" {
        let mut changes = Map::new();
        changes.insert("scrubAction".to_string(), json!("hash"));
        if let Some(description) = describe_hash_instead(text(&rule, "description"), signal) {
            changes.insert("description".to_string(), json!(description));
        }
        service
            .update_one_by_id(table, rule_id, changes, None, &asked.props)
            .await?;
    }
    Ok(HidingRule::of(signal, &rule))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        match value {
            Value::Object(row) => row,
            _ => PgRow::new(),
        }
    }

    /// Either kind's readers, as the models have them.
    #[test]
    fn either_kinds_readers_may_ask_which_rules_hide_addresses() {
        let mut readers: Vec<&str> = Vec::new();
        for signal in [RuleSignal::Log, RuleSignal::Trace] {
            let of = Permissions::Of(Model::Table(signal.table_name()), DatabaseRequestType::Read);
            for permission in of.list() {
                if !readers.contains(permission) {
                    readers.push(permission);
                }
            }
        }
        assert_eq!(readers, READ_EITHER_KIND);
    }

    #[test]
    fn a_request_names_a_kind_and_each_rule_once() {
        let id = "0a000000-0000-4000-8000-00000000000a";
        let asked = counts_asked(&json!({
            "signal": "log",
            "scrubRuleIds": [format!(" {} ", id.to_uppercase()), id, "not an id", 4, null],
        }));
        assert_eq!(asked, Some((RuleSignal::Log, vec![id.to_string()])));
        assert_eq!(
            counts_asked(&json!({ "signal": "trace" })),
            Some((RuleSignal::Trace, Vec::new()))
        );
        for body in [json!({}), json!({ "signal": "metric" }), json!([])] {
            assert_eq!(counts_asked(&body), None, "{body}");
        }
        let many: Vec<String> = (0..150)
            .map(|index| Uuid::from_u128(index).to_string())
            .collect();
        let asked = counts_asked(&json!({ "signal": "log", "scrubRuleIds": many }));
        assert_eq!(asked.map(|(_, ids)| ids.len()), Some(MAX_RULES_PER_REQUEST));
    }

    /// What the ingest runs over the part of a record an address is read from, and does not hash.
    #[test]
    fn a_rule_hides_addresses_where_security_events_reads_them() {
        let hides = |signal, pattern: &str, action: &str, fields: &str| {
            let rule = row(
                json!({ "patternType": pattern, "scrubAction": action, "fieldsToScrub": fields }),
            );
            hides_addresses(signal, &rule)
        };
        for fields in ["", "both", "body", "attributes"] {
            assert!(
                hides(RuleSignal::Log, "ipAddress", "redact", fields),
                "{fields}"
            );
        }
        for fields in ["", "all", "attributes"] {
            assert!(
                hides(RuleSignal::Trace, "ipAddress", "mask", fields),
                "{fields}"
            );
        }
        assert!(hides(RuleSignal::Log, "ipAddress", "", "both"));
        for (signal, fields) in [
            (RuleSignal::Trace, "name"),
            (RuleSignal::Trace, "events"),
            (RuleSignal::Log, "all"),
        ] {
            assert!(!hides(signal, "ipAddress", "redact", fields), "{fields}");
        }
        assert!(!hides(RuleSignal::Log, "ipAddress", "hash", "both"));
        assert!(!hides(RuleSignal::Log, "email", "redact", "both"));
    }

    /// Only a description Scrub It wrote is brought in line, and it stays as long as it may be.
    #[test]
    fn a_description_scrub_it_wrote_says_what_the_rule_now_does() {
        let made = "Made by Data Security (\"Scrub it\") for a finding. It redacts every ip address in log bodies from now on. Undo it in Scrub Rules.";
        let said = describe_hash_instead(made, RuleSignal::Log);
        assert_eq!(
            said.as_deref(),
            Some("Made by Data Security (\"Scrub it\") for a finding. It hashes every ip address in log bodies from now on, rather than redacting it: people see a token instead of the address, and Security Events, which reads these logs, still sees the address behind it, so it can say which one to block. Undo it in Scrub Rules.")
        );
        let masks = "Made by Data Security (\"Scrub it\"). It masks every ip address in attributes from now on.";
        assert!(describe_hash_instead(masks, RuleSignal::Trace)
            .is_some_and(|said| said.contains("which reads these spans")));
        for description in [
            "",
            "Hides client addresses.",
            "Made by Data Security (\"Scrub it\"). It hashes every ip address in log bodies from now on.",
            "Made by Data Security (\"Scrub it\"). It redacts every ip address in bodies. Not from now on.",
        ] {
            assert_eq!(describe_hash_instead(description, RuleSignal::Log), None);
        }
        let long = format!("{made}{}", "x".repeat(400));
        let cut = describe_hash_instead(&long, RuleSignal::Log).unwrap_or_default();
        assert_eq!(cut.chars().count(), MAX_DESCRIPTION_LENGTH);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn a_rules_count_is_its_services_the_most_first() {
        let rule = "0a000000-0000-4000-8000-00000000000a";
        let other = "0b000000-0000-4000-8000-00000000000b";
        let service = "0c000000-0000-4000-8000-00000000000c";
        let rows = [
            json!({ "readRuleId": rule, "readServiceId": service, "readServiceVersion": "1.2", "readValueCount": "7", "readLastChangedAt": "2026-12-01 10:00:00" }),
            json!({ "readRuleId": other, "readServiceId": "", "readServiceVersion": "", "readValueCount": "2", "readLastChangedAt": "" }),
            json!({ "readRuleId": rule, "readServiceId": service, "readServiceVersion": "1.3", "readValueCount": "9", "readLastChangedAt": "2026-12-02 11:30:00" }),
        ];
        let names = HashMap::from([(service.to_string(), "checkout".to_string())]);
        let counts = fold_counts(&rows, &names);
        assert_eq!(
            json!(counts),
            json!([
                {
                    "scrubRuleId": rule, "valueCount": 16, "lastChangedAt": "2026-12-02T11:30:00.000Z",
                    "services": [
                        { "serviceId": service, "serviceName": "checkout", "serviceVersion": "1.3", "valueCount": 9, "lastChangedAt": "2026-12-02T11:30:00.000Z" },
                        { "serviceId": service, "serviceName": "checkout", "serviceVersion": "1.2", "valueCount": 7, "lastChangedAt": "2026-12-01T10:00:00.000Z" },
                    ],
                },
                {
                    "scrubRuleId": other, "valueCount": 2, "lastChangedAt": "",
                    "services": [
                        { "serviceId": "", "serviceName": "", "serviceVersion": "", "valueCount": 2, "lastChangedAt": "" },
                    ],
                },
            ])
        );
    }
}
