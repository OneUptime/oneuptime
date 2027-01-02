//! What the detection rules page asks about the rules beside the rules themselves
//! (`DetectionRuleAPI.ts`): how long the events they read are kept, the events that came too late
//! for any of them, and the events a rule that counts could not count.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::detection_reads::{check_read_fits, push_second, read_date, read_number, read_text};
use crate::detection_rule_exceptions::{
    exceptions_match, is_no_test_event, load_exceptions_for_project,
};
use crate::security_arrivals::iso;
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::{id_of, object, select, table, text_of};
use crate::security_event_rows::project_retention_days;
use crate::security_event_scope::{event_filter, push_event_filter};
use crate::sigma_clickhouse::{compile, field_has_value, holds_shared_scrub_placeholder};
use crate::sigma_correlations::Correlation;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, NaiveTime, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_security::log_parsers::scrubbed::{
    scrubbed_address_attributes, scrubbed_user_attributes, ScrubbedAddressPlace,
    ScrubbedAddressRole, ScrubbedUserRole, USER_HIDDEN_BY_SCRUB_RULE,
};
use ou_security::sigma::{parse_definition, DetectionRuleDefinition};
use ou_security_rules::reader::RuleReader;
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// The days of late arrivals the page says.
const LATE_ARRIVAL_NOTICE_DAYS: i64 = 7;
const LATE_ARRIVAL_MAX_SOURCES: i64 = 100;
/// The hours of events the uncounted are counted over.
const UNCOUNTED_PERIOD_IN_HOURS: i64 = 24;
const MAX_RULES_PER_ASK: usize = 50;
/// The values the rules of one read send, with room for the read's own.
const UNCOUNTED_READ_PARAMETER_BUDGET: usize = 800;
const UNCOUNTED_CACHE_TTL: StdDuration = StdDuration::from_secs(5 * 60);
const MAX_CACHED_ANSWERS: usize = 2_000;
/// The rules the retention answer names.
const MAX_LISTED_RULES: usize = 50;
const DAY_IN_SECONDS: i64 = 24 * 60 * 60;

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// Who asks, and what reads for them.
struct Asker<'a> {
    pool: &'a PgPool,
    service: PgService,
    props: &'a InteractionProps,
    project: Uuid,
}

impl<'a> Asker<'a> {
    fn of(
        state: &'a PlatformDomainState,
        headers: &'a RequestHeaders,
    ) -> Result<Self, PlatformError> {
        let pool = state
            .store
            .pg_pool()
            .ok_or_else(|| PlatformError::failed("The project's database is not reachable."))?;
        let props = headers.props()?;
        let project = props
            .normalized_tenant_id()
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| bad_data("Project ID is required"))?;
        Ok(Self {
            pool,
            service: dashboard_pg_service(pool, state),
            props,
            project,
        })
    }

    /// The project's detection rules the asker may read, of those `query` names.
    async fn rules(
        &self,
        mut query: Map<String, Value>,
        columns: &[&str],
        limit: u32,
    ) -> Result<Vec<PgRow>, ou_db_pg::DbError> {
        query.insert("projectId".to_string(), json!(self.project));
        let found = self
            .service
            .find_by(
                table("DetectionRule")?,
                query,
                Some(&select(columns)),
                Some(&object([("_id", json!("ASC"))])),
                0,
                limit,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }
}

async fn answered<'a, F>(
    state: &'a PlatformDomainState,
    headers: &'a RequestHeaders,
    checks: &'static [Check],
    answer: impl FnOnce(Asker<'a>) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, PlatformError>>,
{
    let no_params = HashMap::new();
    let refused = first_refusal(
        checks,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &Value::Null,
    )
    .await;
    if let Some(refused) = refused {
        return refused;
    }
    let answer = match Asker::of(state, headers) {
        Ok(asker) => answer(asker).await,
        Err(error) => Err(error),
    };
    match answer {
        Ok(body) => Json(body).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn clickhouse_rows(
    state: &PlatformDomainState,
    stmt: impl FnOnce(&ClickHouseClient) -> Statement,
) -> Result<Vec<Value>, PlatformError> {
    let client = state
        .store
        .clickhouse_client()
        .ok_or_else(|| PlatformError::failed("The project's security events are not reachable."))?;
    let stmt = stmt(client);
    check_read_fits(&stmt).map_err(bad_data)?;
    client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|error| PlatformError::Internal(error.to_string()))
}

// ---------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------

static RETENTION_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
];

/// `POST /detection-rule/retention`: the days security events are kept, and the enabled rules that
/// look further back, the furthest first; `null` for one who may not read the rules.
pub(crate) async fn post_retention(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    answered(&state, &headers, &RETENTION_CHECKS, |asker| async move {
        let days = project_retention_days(asker.pool, asker.project)
            .await
            .map_err(PlatformError::Internal)?;
        let columns = ["_id", "name", "sigmaRuleYaml"];
        let rules = match asker
            .rules(object([("isEnabled", json!(true))]), &columns, u32::MAX)
            .await
        {
            Ok(rules) => Some(rules),
            Err(error) => match map_db_error(error) {
                PlatformError::NotAuthorized(_)
                | PlatformError::Refused {
                    code: ExceptionCode::PaymentRequiredException,
                    ..
                } => None,
                error => return Err(error),
            },
        };
        let mut past: Vec<(i64, String, Value)> = Vec::new();
        for rule in rules.iter().flatten() {
            let yaml = text_of(rule, "sigmaRuleYaml").unwrap_or("");
            let Ok(definition) = parse_definition(yaml, None) else {
                continue;
            };
            let DetectionRuleDefinition::Correlation {
                correlation, steps, ..
            } = &definition
            else {
                continue;
            };
            let lookback = Correlation { correlation, steps }.lookback_in_seconds();
            if lookback > days * DAY_IN_SECONDS {
                let name = text_of(rule, "name").unwrap_or("").to_string();
                let listed = json!({
                    "id": id_of(rule, "_id"),
                    "name": name,
                    "type": definition.rule_type(),
                    "lookbackInSeconds": lookback,
                });
                past.push((lookback, name.to_lowercase(), listed));
            }
        }
        past.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let has_more = past.len() > MAX_LISTED_RULES;
        let listed: Vec<Value> = past
            .into_iter()
            .take(MAX_LISTED_RULES)
            .map(|(_, _, rule)| rule)
            .collect();
        Ok(json!({
            "retentionInDays": days,
            "rulesPastRetention": rules.is_some().then_some(listed),
            "hasMoreRulesPastRetention": has_more,
        }))
    })
    .await
}

// ---------------------------------------------------------------------------
// Late arrivals
// ---------------------------------------------------------------------------

static LATE_ARRIVAL_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanRead(
        "DetectionRule",
        "Seeing the events your rules did not check takes a role that can read detection rules.",
    ),
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Seeing the events your rules did not check takes a role that can read security events.",
    ),
];

/// `POST /detection-rule/late-arrivals`: the events of the last week that arrived more than a day
/// after they happened, which no rule judges, by the product they came from.
pub(crate) async fn post_late_arrivals(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let state = state.as_ref();
    answered(state, &headers, &LATE_ARRIVAL_CHECKS, |asker| async move {
        let filter = event_filter(asker.pool, asker.props, "SecurityEventLateArrivalV1").await?;
        let today = Utc::now().date_naive().and_time(NaiveTime::MIN).and_utc();
        let since = today - Duration::days(LATE_ARRIVAL_NOTICE_DAYS - 1);
        let rows = clickhouse_rows(state, |client| {
            let mut stmt = Statement::from_sql("SELECT vendorName, productName, countMerge(eventCountState) AS eventCount, minMerge(happenedFromState) AS happenedFrom, maxMerge(happenedToState) AS happenedTo, minMerge(arrivedFromState) AS arrivedFrom, maxMerge(arrivedToState) AS arrivedTo FROM ");
            stmt.push_identifier(client.database());
            stmt.push_sql(".SecurityEventLateArrivalV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, asker.project.to_string());
            stmt.push_sql(" AND day >= ");
            push_second(&mut stmt, since);
            push_event_filter(&mut stmt, &filter);
            stmt.push_sql(" GROUP BY vendorName, productName ORDER BY eventCount DESC, productName ASC, vendorName ASC LIMIT ");
            stmt.push_param(ChParamType::Int64, LATE_ARRIVAL_MAX_SOURCES.to_string());
            stmt
        })
        .await?;
        let mut count = 0;
        let sources: Vec<Value> = rows
            .iter()
            .filter_map(|row| {
                let date = |column: &str| read_date(row.get(column)).map(iso);
                let events = read_number(row.get("eventCount"));
                let source = json!({
                    "vendorName": read_text(row.get("vendorName")),
                    "productName": read_text(row.get("productName")),
                    "eventCount": events,
                    "happenedFrom": date("happenedFrom")?,
                    "happenedTo": date("happenedTo")?,
                    "arrivedFrom": date("arrivedFrom")?,
                    "arrivedTo": date("arrivedTo")?,
                });
                (events > 0).then(|| {
                    count += events;
                    source
                })
            })
            .collect();
        Ok(json!({
            "arrivedSince": iso(since),
            "eventCount": count,
            "sources": sources,
        }))
    })
    .await
}

// ---------------------------------------------------------------------------
// What the rules could not count
// ---------------------------------------------------------------------------

static UNCOUNTED_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanRead(
        "DetectionRule",
        "Seeing what your rules could not count takes a role that can read detection rules.",
    ),
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Seeing what your rules could not count takes a role that can read security events.",
    ),
];

type CachedAnswers = HashMap<String, (Instant, Vec<Value>)>;
static UNCOUNTED: LazyLock<Mutex<CachedAnswers>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// How an event says a scrub rule hid the value of a field (`getHiddenValueMarker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HiddenValueMarker {
    pub(crate) hidden_key: &'static str,
    pub(crate) in_key: &'static str,
    pub(crate) in_traces: &'static str,
    /// The column that may hold what the rule left instead.
    pub(crate) stored_in: Option<&'static str>,
}

/// The marker of the field a rule groups by; of any other field, the client's address's.
pub(crate) fn hidden_value_marker(field: &str) -> HiddenValueMarker {
    let of_user = |role, column| {
        let [hidden_key, _, in_key, _] = scrubbed_user_attributes(role);
        HiddenValueMarker {
            hidden_key,
            in_key,
            in_traces: "trace",
            stored_in: Some(column),
        }
    };
    let of_address = |role| {
        let keys = scrubbed_address_attributes(role);
        HiddenValueMarker {
            hidden_key: keys.hidden,
            in_key: keys.scrubbed_in,
            in_traces: ScrubbedAddressPlace::SpanAttributes.as_str(),
            stored_in: None,
        }
    };
    match field.trim() {
        "principalUser" => of_user(ScrubbedUserRole::Principal, "principalUser"),
        "targetUser" => of_user(ScrubbedUserRole::Target, "targetUser"),
        "targetIp" => of_address(ScrubbedAddressRole::Target),
        _ => of_address(ScrubbedAddressRole::Principal),
    }
}

/// `attributes[key] = value`.
pub(crate) fn attribute_is(stmt: &mut Statement, key: &str, value: &str) {
    stmt.push_sql("attributes[");
    stmt.push_text_param(key, ParamOptions::plain());
    stmt.push_sql("] = ");
    stmt.push_text_param(value, ParamOptions::plain());
}

/// One rule as the read asks about it.
struct CountedRule {
    id: String,
    field: String,
    condition: Statement,
    skipped: Option<Statement>,
}

impl CountedRule {
    /// What the read calls the events the rule matches, skips, could count, and could not for a
    /// scrub rule.
    fn push_names(&self, stmt: &mut Statement, index: usize) {
        let marker = hidden_value_marker(&self.field);
        stmt.push_sql("(");
        stmt.append(&self.condition);
        stmt.push_sql(&format!(") AS __matches_{index}, ("));
        match &self.skipped {
            Some(skipped) => stmt.append(skipped),
            None => stmt.push_sql("false"),
        };
        stmt.push_sql(&format!(") AS __skipped_{index}, ("));
        stmt.append(&field_has_value(&self.field));
        stmt.push_sql(&format!(") AS __hasValue_{index}, ("));
        attribute_is(stmt, marker.hidden_key, USER_HIDDEN_BY_SCRUB_RULE);
        if let Some(column) = marker.stored_in {
            stmt.push_sql(" OR ");
            stmt.append(&holds_shared_scrub_placeholder(column));
        }
        stmt.push_sql(&format!(") AS __hidden_{index}, "));
        attribute_is(stmt, marker.in_key, marker.in_traces);
        stmt.push_sql(&format!(" AS __inTraces_{index}"));
    }

    fn parameters(&self) -> usize {
        let mut stmt = Statement::new();
        self.push_names(&mut stmt, 0);
        stmt.params.len()
    }
}

/// The rules in as few reads as their values fit (`packUncountedRules`).
fn packs(rules: &[CountedRule]) -> Vec<&[CountedRule]> {
    let mut packs = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (index, rule) in rules.iter().enumerate() {
        let cost = rule.parameters();
        if index > start && used + cost > UNCOUNTED_READ_PARAMETER_BUDGET {
            packs.push(&rules[start..index]);
            (start, used) = (index, 0);
        }
        used += cost;
    }
    if start < rules.len() {
        packs.push(&rules[start..]);
    }
    packs
}

fn uncounted_statement(
    client: &ClickHouseClient,
    project: Uuid,
    rules: &[CountedRule],
    filter: &TelemetryServiceFilter,
) -> Statement {
    let mut stmt = Statement::from_sql("WITH ");
    for (index, rule) in rules.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(", ");
        }
        rule.push_names(&mut stmt, index);
    }
    let counts: Vec<String> = (0..rules.len())
        .map(|n| {
            let kept = format!("__matches_{n} AND NOT __skipped_{n}");
            let uncounted = format!("{kept} AND NOT __hasValue_{n}");
            format!("countIf({kept}) AS matched_{n}, countIf({uncounted}) AS uncounted_{n}, countIf({uncounted} AND __hidden_{n} AND NOT __inTraces_{n}) AS hiddenInLogs_{n}, countIf({uncounted} AND __hidden_{n} AND __inTraces_{n}) AS hiddenInTraces_{n}")
        })
        .collect();
    stmt.push_sql(&format!(" SELECT {} FROM ", counts.join(", ")));
    stmt.push_identifier(client.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project.to_string());
    let until = Utc::now();
    for (comparison, at) in [
        (">=", until - Duration::hours(UNCOUNTED_PERIOD_IN_HOURS)),
        ("<", until),
    ] {
        stmt.push_sql(&format!(" AND time {comparison} "));
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
    }
    push_event_filter(&mut stmt, filter);
    let any: Vec<String> = (0..rules.len()).map(|n| format!("__matches_{n}")).collect();
    stmt.push_sql(&format!(
        " AND ({}) AND retentionDate >= ",
        any.join(" OR ")
    ));
    push_second(&mut stmt, until);
    stmt.push_sql(" AND ").append(&is_no_test_event());
    stmt
}

/// The ids a body asks about (`readRuleIds`), each once.
fn read_rule_ids(body: &Value) -> Result<Vec<Uuid>, PlatformError> {
    let ids = body
        .get("detectionRuleIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            bad_data("Send the ids of the detection rules to read, as detectionRuleIds.")
        })?;
    if ids.len() > MAX_RULES_PER_ASK {
        return Err(bad_data(format!(
            "Ask about at most {MAX_RULES_PER_ASK} detection rules at a time."
        )));
    }
    let mut seen = BTreeSet::new();
    let mut read = Vec::new();
    for id in ids {
        let id = id
            .as_str()
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
            .ok_or_else(|| {
                bad_data("Each detection rule id must be the id of a detection rule.")
            })?;
        if seen.insert(id) {
            read.push(id);
        }
    }
    Ok(read)
}

/// Whether a rule leaves out events that have no value to group by: one that counts.
fn leaves_out_events(rule: &PgRow) -> bool {
    let has_text = |column: &str| text_of(rule, column).is_some_and(|text| !text.trim().is_empty());
    let threshold = rule.get("matchCountThreshold").and_then(Value::as_f64);
    rule.get("isEnabled") != Some(&Value::Bool(false))
        && has_text("sigmaRuleYaml")
        && has_text("groupByField")
        && (has_text("distinctCountField") || threshold.is_some_and(|threshold| threshold > 1.0))
}

/// `POST /detection-rule/uncounted` with `{ detectionRuleIds }`: for each rule that counts by a
/// field, the events of the last day it matched and could not count for want of a value, and how
/// many of those a scrub rule hid the value of.
pub(crate) async fn post_uncounted(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state = state.as_ref();
    answered(state, &headers, &UNCOUNTED_CHECKS, |asker| async move {
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let ids = read_rule_ids(&body)?;
        let answer = |rules: Vec<Value>| json!({ "periodInHours": UNCOUNTED_PERIOD_IN_HOURS, "rules": rules });
        if ids.is_empty() {
            return Ok(answer(Vec::new()));
        }
        let filter = event_filter(asker.pool, asker.props, "SecurityEventItemV1").await?;
        let columns = [
            "_id",
            "isEnabled",
            "sigmaRuleYaml",
            "groupByField",
            "distinctCountField",
            "matchCountThreshold",
        ];
        let named = json!({ "_type": "Includes", "value": ids });
        let mut rules = asker
            .rules(object([("_id", named)]), &columns, MAX_RULES_PER_ASK as u32)
            .await
            .map_err(map_db_error)?;
        rules.retain(leaves_out_events);
        if rules.is_empty() {
            return Ok(answer(Vec::new()));
        }
        let key = json!([
            asker.project,
            filter.service_ids,
            filter.excluded_service_ids,
            rules
        ])
        .to_string();
        if let Some((read_at, rules)) = UNCOUNTED.lock().get(&key) {
            if read_at.elapsed() < UNCOUNTED_CACHE_TTL {
                return Ok(answer(rules.clone()));
            }
        }
        let now = Utc::now();
        let rule_ids: Vec<Uuid> = rules
            .iter()
            .filter_map(|rule| Uuid::parse_str(&id_of(rule, "_id")?).ok())
            .collect();
        let exceptions = load_exceptions_for_project(
            asker.pool,
            asker.project,
            &rule_ids,
            now - Duration::hours(UNCOUNTED_PERIOD_IN_HOURS),
            now,
            now,
        )
        .await
        .map_err(PlatformError::Internal)?;
        let mut reader = RuleReader::new(asker.pool, asker.project);
        let mut counted = Vec::new();
        for rule in &rules {
            let text = |column: &str| text_of(rule, column).unwrap_or("").trim().to_string();
            let Some(id) = id_of(rule, "_id") else {
                continue;
            };
            // A rule that cannot be judged says so on its own page.
            let Ok(definition) = parse_definition(&text("sigmaRuleYaml"), None) else {
                continue;
            };
            let Ok(DetectionRuleDefinition::Single { rule: sigma, .. }) =
                reader.bind(definition).await
            else {
                continue;
            };
            let Ok(condition) = compile(&sigma) else {
                continue;
            };
            let skipped = Uuid::parse_str(&id)
                .ok()
                .and_then(|id| exceptions.get(&id))
                .and_then(|exceptions| exceptions_match(exceptions));
            counted.push(CountedRule {
                id,
                field: text("groupByField"),
                condition,
                skipped,
            });
        }
        let mut answered_rules = Vec::new();
        for pack in packs(&counted) {
            let rows = clickhouse_rows(state, |client| {
                uncounted_statement(client, asker.project, pack, &filter)
            })
            .await?;
            for (index, rule) in pack.iter().enumerate() {
                let count = |name: &str| {
                    read_number(rows.first().and_then(|row| row.get(format!("{name}_{index}"))))
                };
                let uncounted = count("uncounted");
                if uncounted > 0 {
                    answered_rules.push(json!({
                        "detectionRuleId": rule.id,
                        "field": rule.field,
                        "matchedCount": uncounted.max(count("matched")),
                        "uncountedCount": uncounted,
                        "hiddenInLogsCount": count("hiddenInLogs"),
                        "hiddenInTracesCount": count("hiddenInTraces"),
                    }));
                }
            }
        }
        let mut cached = UNCOUNTED.lock();
        if cached.len() >= MAX_CACHED_ANSWERS {
            cached.retain(|_, (read_at, _)| read_at.elapsed() < UNCOUNTED_CACHE_TTL);
        }
        cached.insert(key, (Instant::now(), answered_rules.clone()));
        Ok(answer(answered_rules))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::ClickHouseConfig;

    fn rule(values: usize) -> CountedRule {
        let mut condition = Statement::new();
        for _ in 0..values {
            condition.push_param(ChParamType::String, "x");
        }
        CountedRule {
            id: String::new(),
            field: "principalIp".to_string(),
            condition,
            skipped: None,
        }
    }

    #[test]
    fn rules_are_read_together_while_their_values_fit() {
        let sizes = |rules: &[CountedRule]| -> Vec<usize> {
            packs(rules).iter().map(|pack| pack.len()).collect()
        };
        assert_eq!(sizes(&[rule(10), rule(10), rule(10)]), [3]);
        assert_eq!(sizes(&[rule(500), rule(400), rule(300)]), [1, 2]);
        assert_eq!(sizes(&[rule(5000), rule(1)]), [1, 1]);
        assert!(sizes(&[]).is_empty());
    }

    #[test]
    fn rules_are_tried_on_the_events_that_one_may_read() -> Result<(), Box<dyn std::error::Error>> {
        let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let filter = TelemetryServiceFilter {
            service_ids: Some(vec!["s1".to_string()]),
            ..TelemetryServiceFilter::default()
        };
        let statement = uncounted_statement(&client, Uuid::nil(), &[rule(1)], &filter);
        let (_, asked) = statement.sql.split_once(" AND time < ").ok_or("no time")?;
        let (before, _) = asked.split_once("__matches_0").ok_or("no rule")?;
        assert!(before.contains(" AND primaryEntityId IN "), "{asked}");
        Ok(())
    }

    #[test]
    fn ids_are_read_once_each_and_anything_else_refused() {
        let id = "0b1c7c1e-93a1-4ad9-9d52-0f2f0d1e4a11";
        let read = read_rule_ids(&json!({ "detectionRuleIds": [id, id.to_uppercase()] }));
        assert!(matches!(read.as_deref(), Ok([one]) if one.to_string() == id));
        for body in [
            json!({}),
            json!({ "detectionRuleIds": ["not an id"] }),
            json!({ "detectionRuleIds": vec![id; 51] }),
        ] {
            assert!(read_rule_ids(&body).is_err(), "{body}");
        }
    }
}
