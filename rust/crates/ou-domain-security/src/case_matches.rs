//! What each of a case's detections matched (`SecurityCaseMatches.ts`): the rule behind it, and the
//! events that met it, with when they happened - the ones the detection kept, or, for one that
//! kept none, those the rule, the indicator or the names in it find in the stretch it fired over.
//!
//! The case's Overview shows them, and what may be blocked from a case is told by them: an
//! address the case's requests only claimed is never blocked, and one only an unvouched proxy's
//! word names waits for a person.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_domain_platform::detection_reads::{check_read_fits, read_number};
use ou_domain_platform::security_data_hooks::common::{
    date_of, id_of, object, select, table, text_of,
};
use ou_domain_platform::security_event_scope::{event_filter, push_event_filter};
use ou_domain_platform::security_signals::cut_short_detection_text_start;
use ou_domain_platform::security_signals::entities::read_security_entities;
use ou_domain_platform::security_signals::matched_events::{
    build_matched_event, read_matched_events, MatchedEvents, SNAPSHOT_COLUMNS,
};
use ou_domain_platform::sigma_clickhouse::{compile, field_expression};
use ou_domain_platform::sigma_correlations::Correlation;
use ou_domain_platform::threat_intel_indicators::{holds_address_in_range, read_range};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, read_claimed_client_address, read_unvouched_forwarding, TrustedProxies,
};
use ou_security::log_parsers::helpers::{get_azure_resource_id_key, is_cloud_resource_id_like};
use ou_security::log_parsers::js::js_trim;
use ou_security::sigma::DetectionRuleDefinition;
use ou_security_rules::reader::RuleReader;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The detections of a case explained: the one that opened it, and its latest.
const MAX_DETECTIONS: usize = 5;
/// The events of each.
const MAX_EVENTS: usize = 25;
/// The longest stretch searched for them.
const MAX_WINDOW_IN_HOURS: i64 = 24;
const PADDING_IN_MINUTES: i64 = 5;
/// How far back a threat intel feed's first match reaches.
const THREAT_INTEL_WINDOW_IN_MINUTES: i64 = 15;
/// OneUptime's own findings, and other products'.
const FINDING_CLASSES: &str = "2004, 2005";
/// The most spellings one read looks for.
const MAX_SPELLINGS: usize = 50;

/// Who reads, and through what.
#[derive(Debug, Clone, Copy)]
pub struct Reader<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The events' store; no event is read where there is none.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The project.
    pub project_id: Uuid,
    /// Who asks.
    pub props: &'a InteractionProps,
}

/// A case's detections, with what each matched (`SecurityCaseMatchesJson`).
#[derive(Debug, Clone, Default)]
pub struct CaseMatches {
    /// The detection that opened the case, then its latest.
    pub detections: Vec<MatchedDetection>,
    /// How many the case holds.
    pub detection_count: i64,
    /// What the asker may not read: "Detections", "Rules" or "Events".
    pub unreadable: BTreeSet<&'static str>,
    /// What could not be read.
    pub failed: BTreeSet<&'static str>,
}

/// One detection, with what it matched.
#[derive(Debug, Clone)]
pub struct MatchedDetection {
    /// What the API says of it but its events.
    pub facts: Map<String, Value>,
    /// The events it matched, oldest first.
    pub events: Vec<Map<String, Value>>,
}

impl CaseMatches {
    /// As the API answers it.
    pub fn to_json(&self) -> Value {
        let detections: Vec<Value> = self
            .detections
            .iter()
            .map(|detection| {
                let mut facts = detection.facts.clone();
                facts.insert("events".to_string(), json!(detection.events));
                Value::Object(facts)
            })
            .collect();
        json!({
            "detections": detections,
            "detectionCount": self.detection_count,
            "unreadableSources": self.unreadable,
            "failedSources": self.failed.difference(&self.unreadable).collect::<Vec<_>>(),
        })
    }

    fn events(&self) -> impl Iterator<Item = &Map<String, Value>> {
        self.detections.iter().flat_map(|detection| &detection.events)
    }

    /// The addresses the case's requests only claimed, which no event verified
    /// (`getCaseClaimedOnlyAddresses`).
    pub fn claimed_only(&self) -> BTreeSet<String> {
        let mut claimed = BTreeSet::new();
        let mut named = BTreeSet::new();
        for event in self.events() {
            let principal = event.get("principalIp").and_then(Value::as_str);
            named.extend(principal.and_then(canonical_address));
            let claim = attributes_of(event).and_then(|attributes| {
                read_claimed_client_address(principal.unwrap_or(""), attributes)
            });
            claimed.extend(claim.and_then(|claim| canonical_address(&claim.address)));
        }
        claimed.retain(|address| !named.contains(address));
        claimed
    }

    /// The addresses of the case that came through a proxy nothing vouches for, each with that
    /// proxy - `""` for one no event names (`getCaseUnvouchedAddresses`).
    pub fn unvouched(&self, proxies: &TrustedProxies) -> BTreeMap<String, String> {
        let mut unvouched = BTreeMap::new();
        for event in self.events() {
            let principal = event
                .get("principalIp")
                .and_then(Value::as_str)
                .and_then(canonical_address);
            let Some(principal) = principal.filter(|address| !unvouched.contains_key(address))
            else {
                continue;
            };
            let hop = attributes_of(event)
                .and_then(|attributes| read_unvouched_forwarding(attributes, Some(proxies)));
            if let Some(hop) = hop {
                unvouched.insert(principal, hop);
            }
        }
        unvouched
    }
}

fn attributes_of(event: &Map<String, Value>) -> Option<&Map<String, Value>> {
    event.get("attributes").and_then(Value::as_object)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A stretch of time events are read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl Window {
    /// Around when a detection was first and last seen (`getDetectionMatchWindow`): as far back
    /// as a rule that counts in windows reads, or a little either side.
    fn around(
        first: Option<DateTime<Utc>>,
        last: Option<DateTime<Utc>>,
        look_back_in_minutes: Option<i64>,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let first = first?;
        let last = last.unwrap_or(first);
        let (back, ahead) = match look_back_in_minutes {
            Some(minutes) if minutes > 0 => (minutes + 1, 1),
            _ => (PADDING_IN_MINUTES, PADDING_IN_MINUTES),
        };
        let start = first.min(last) - Duration::minutes(back);
        let end = (first.max(last) + Duration::minutes(ahead))
            .min(start + Duration::hours(MAX_WINDOW_IN_HOURS))
            .min(now);
        Some(Self {
            start,
            end: end.max(start),
        })
    }

    /// The same of a correlation, whose events reach back before its run
    /// (`getCorrelationMatchWindow`).
    fn of_correlation(
        correlation: Correlation<'_>,
        rule_window_in_minutes: i64,
        first: Option<DateTime<Utc>>,
        last: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let first = first?;
        let last = last.unwrap_or(first);
        let (first, last) = (first.min(last), first.max(last));
        let run_start = first - Duration::minutes(rule_window_in_minutes);
        let start = correlation.reads_from(run_start) - Duration::minutes(1);
        let end = (last + Duration::minutes(1))
            .min(
                (start + Duration::hours(MAX_WINDOW_IN_HOURS)).max(first + Duration::minutes(1)),
            )
            .min(now);
        Some(Self {
            start,
            end: end.max(start),
        })
    }
}

/// Which events a detection matched (`MatchLookup`).
#[derive(Debug, Clone)]
struct Lookup {
    basis: &'static str,
    condition: Statement,
    window: Window,
    without_findings: bool,
}

fn text_param(stmt: &mut Statement, text: &str) {
    stmt.push_text_param(text, ParamOptions::plain());
}

/// The spellings events name a value in: as written, in lower case and in capitals; a cloud
/// resource's ID as written - one name may differ from another by case alone - but for Azure's,
/// which events keep in lower case (`getObservableSearchValues`).
fn spellings(values: &[String]) -> Vec<String> {
    let mut spellings: Vec<String> = Vec::new();
    for value in values {
        let value = js_trim(value);
        if value.is_empty() {
            continue;
        }
        let forms = match get_azure_resource_id_key(value) {
            Some(key) => vec![key, value.to_string(), value.to_uppercase()],
            None if is_cloud_resource_id_like(value) => vec![value.to_string()],
            None => vec![value.to_string(), value.to_lowercase(), value.to_uppercase()],
        };
        for form in forms {
            if spellings.len() < MAX_SPELLINGS && !spellings.contains(&form) {
                spellings.push(form);
            }
        }
    }
    spellings
}

/// Whether an event names one of `values`.
fn names_any(values: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("hasAny(observables, ");
    stmt.push_text_array_param(
        &spellings(values),
        ParamOptions {
            read_by_index: true,
            ..ParamOptions::plain()
        },
    );
    stmt.push_sql(")");
    stmt
}

/// Whether an event names an indicator, or an address of the range it is (`indicatorCondition`).
fn names_indicator(value: &str) -> Statement {
    let named = names_any(&[value.to_string()]);
    let Some(range) = read_range(value) else {
        return named;
    };
    let mut stmt = Statement::from_sql("(");
    stmt.append(&named);
    stmt.push_sql(" OR ");
    stmt.append(&holds_address_in_range("observables", &range));
    stmt.push_sql(")");
    stmt
}

/// What a saved rule matched of a group (`buildRuleCondition`).
fn rule_condition(
    definition: &DetectionRuleDefinition,
    group_by: &str,
    group_value: &str,
) -> Result<Option<(&'static str, Statement)>, String> {
    let cut_short = cut_short_detection_text_start(group_value);
    let (basis, condition, group) = match definition {
        DetectionRuleDefinition::Single { rule, .. } => {
            let group = (!group_by.is_empty()).then(|| field_expression(group_by));
            ("RuleCondition", compile(rule)?, group)
        }
        DetectionRuleDefinition::Correlation { steps, .. } if steps.is_empty() => return Ok(None),
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => {
            let (condition, group) = Correlation { correlation, steps }.events_read()?;
            ("CorrelationSteps", condition, group)
        }
    };
    let mut stmt = Statement::from_sql("(");
    stmt.append(&condition);
    stmt.push_sql(")");
    if let Some(group) = group {
        if let Some(start) = cut_short {
            stmt.push_sql(" AND startsWith(");
            stmt.append(&group);
            stmt.push_sql(", ");
            text_param(&mut stmt, start);
            stmt.push_sql(")");
        } else if !group_value.is_empty() {
            stmt.push_sql(" AND ");
            stmt.append(&group);
            stmt.push_sql(" = ");
            text_param(&mut stmt, group_value);
        }
    }
    check_read_fits(&stmt)?;
    Ok(Some((basis, stmt)))
}

/// What a detection with no rule to ask matched (`buildFallbackLookup`): the indicator a feed
/// knows, the event a product recorded, or whatever names what the detection does.
fn fallback(detection: &PgRow, now: DateTime<Utc>) -> Option<Lookup> {
    let at = |column: &str| detection.get(column).and_then(date_of);
    let (first, last) = (at("firstSeenAt"), at("lastSeenAt"));
    let trimmed = |column: &str| text_of(detection, column).unwrap_or("").trim().to_string();
    let group_value = trimmed("groupValue");
    let event_uid = trimmed("eventUid");
    match text_of(detection, "source") {
        Some("Threat Intel") if !group_value.is_empty() => Some(Lookup {
            basis: "Indicator",
            condition: names_indicator(&group_value),
            window: Window::around(first, last, Some(THREAT_INTEL_WINDOW_IN_MINUTES), now)?,
            without_findings: true,
        }),
        Some("Connected Product") if !event_uid.is_empty() => {
            let mut condition = Statement::from_sql("eventUid = ");
            text_param(&mut condition, &event_uid);
            Some(Lookup {
                basis: "RecordedEvent",
                condition,
                window: Window::around(first, last, Some(24 * 60 - 1), now)?,
                without_findings: false,
            })
        }
        _ => {
            let values: Vec<String> = if group_value.is_empty() {
                read_security_entities(detection.get("entities"))
                    .into_iter()
                    .map(|entity| entity.value)
                    .collect()
            } else {
                group_value
                    .split(" / ")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .collect()
            };
            if values.is_empty() {
                return None;
            }
            Some(Lookup {
                basis: "NamedEntities",
                condition: names_any(&values),
                window: Window::around(first, last, None, now)?,
                without_findings: true,
            })
        }
    }
}

/// Whether the asker may read an event a detection kept (`isKeptEventReadable`).
fn may_read(event: &Map<String, Value>, filter: &TelemetryServiceFilter) -> bool {
    let source = event
        .get("sourceId")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .unwrap_or_default();
    let holds = |ids: &Option<Vec<String>>| {
        ids.as_ref().map(|ids| {
            (
                ids.is_empty(),
                ids.iter().any(|id| id.trim().to_lowercase() == source),
            )
        })
    };
    if !source.is_empty() && matches!(holds(&filter.excluded_service_ids), Some((_, true))) {
        return false;
    }
    match holds(&filter.service_ids) {
        None | Some((true, _)) => true,
        Some((false, is_named)) => !source.is_empty() && is_named,
    }
}

fn is_refused(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::PaymentRequired(_)
    )
}

impl CaseMatches {
    /// Keeps why a source could not be read (`SecurityCaseSourceTracker.read`).
    fn note(&mut self, source: &'static str, error: &DbError) {
        if is_refused(error) {
            self.unreadable.insert(source);
        } else {
            self.failed.insert(source);
            tracing::error!(%error, "Security case matches: the {source} could not be read:");
        }
    }
}

impl Reader<'_> {
    async fn find(
        &self,
        name: &str,
        query: Map<String, Value>,
        columns: &[&str],
        sort: (&str, &str),
        limit: usize,
        props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        let found = self
            .service
            .find_by(
                table(name)?,
                query,
                Some(&select(columns)),
                Some(&object([(sort.0, json!(sort.1))])),
                0,
                limit,
                props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// What the case's detections matched; `None` for a case the asker cannot see (`build`).
    ///
    /// # Errors
    ///
    /// When the case itself cannot be read.
    pub async fn matches(
        &self,
        case_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<CaseMatches>, DbError> {
        let of_project = |extra: (&str, Value)| {
            object([("projectId", json!(self.project_id)), extra])
        };
        let case = self
            .find(
                "SecurityCase",
                of_project(("_id", json!(case_id))),
                &["_id", "detectionCount"],
                ("_id", "ASC"),
                1,
                self.props,
            )
            .await?;
        let Some(case) = case.first() else {
            return Ok(None);
        };
        let mut matches = CaseMatches {
            detection_count: read_number(case.get("detectionCount")),
            ..CaseMatches::default()
        };
        let columns = [
            "_id",
            "title",
            "severity",
            "source",
            "ruleName",
            "groupValue",
            "entities",
            "eventCount",
            "fireCount",
            "firstSeenAt",
            "lastSeenAt",
            "sampleMessage",
            "eventUid",
            "detectionRuleId",
            "threatIntelFeedId",
            "securityEventConnectionId",
        ];
        let mut detections: Vec<PgRow> = Vec::new();
        for (sort, limit) in [
            (("firstSeenAt", "ASC"), 1),
            (("lastSeenAt", "DESC"), MAX_DETECTIONS),
        ] {
            let query = of_project(("securityCaseId", json!(case_id)));
            let read = self
                .find("SecurityDetection", query, &columns, sort, limit, self.props)
                .await;
            match read {
                Ok(rows) => {
                    for row in rows {
                        let id = id_of(&row, "_id");
                        let is_known = detections.iter().any(|known| id_of(known, "_id") == id);
                        if !is_known && detections.len() < MAX_DETECTIONS {
                            detections.push(row);
                        }
                    }
                }
                Err(error) => {
                    matches.note("Detections", &error);
                    return Ok(Some(matches));
                }
            }
        }
        matches.detection_count = matches
            .detection_count
            .max(i64::try_from(detections.len()).unwrap_or(i64::MAX));
        if detections.is_empty() {
            return Ok(Some(matches));
        }

        let ids = |column: &str| -> Vec<String> {
            let ids: BTreeSet<String> = detections
                .iter()
                .filter_map(|detection| id_of(detection, column))
                .collect();
            ids.into_iter().collect()
        };
        let named = |ids: Vec<String>| ("_id", json!({ "_type": "Includes", "value": ids }));
        let rule_ids = ids("detectionRuleId");
        let mut rules: Vec<PgRow> = Vec::new();
        if !rule_ids.is_empty() {
            let limit = rule_ids.len();
            let columns = [
                "_id",
                "name",
                "description",
                "sigmaRuleYaml",
                "isEnabled",
                "isRealTime",
                "groupByField",
                "distinctCountField",
                "matchCountThreshold",
                "evaluationIntervalInMinutes",
                "responseSteps",
            ];
            let query = of_project(named(rule_ids));
            match self
                .find("DetectionRule", query, &columns, ("_id", "ASC"), limit, self.props)
                .await
            {
                Ok(read) => rules = read,
                Err(error) => matches.note("Rules", &error),
            }
        }
        let filter = match event_filter(self.pool, self.props, "SecurityEventItemV1").await {
            Ok(filter) => Some(filter),
            Err(error) => {
                matches.failed.insert("Events");
                tracing::error!(%error, "Security case matches: whose events the asker reads could not be told:");
                None
            }
        };
        // What a detection kept, read as OneUptime: who may read it is told by the events' source.
        let detection_ids = ids("_id");
        let limit = detection_ids.len();
        let kept = self
            .find(
                "SecurityDetection",
                object([named(detection_ids)]),
                &["_id", "matchedEvents"],
                ("_id", "ASC"),
                limit,
                &InteractionProps::root(),
            )
            .await;
        let kept: BTreeMap<String, MatchedEvents> = match kept {
            Ok(rows) => rows
                .iter()
                .filter_map(|row| {
                    Some((id_of(row, "_id")?, read_matched_events(row.get("matchedEvents"))?))
                })
                .collect(),
            Err(error) => {
                tracing::error!(%error, "Security case matches: what the detections kept could not be read:");
                BTreeMap::new()
            }
        };
        let mut reader = RuleReader::new(self.pool, self.project_id);
        for (index, detection) in detections.iter().enumerate() {
            let rule_id = id_of(detection, "detectionRuleId");
            let rule = rules
                .iter()
                .find(|rule| rule_id.is_some() && id_of(rule, "_id") == rule_id);
            let kept = id_of(detection, "_id").and_then(|id| kept.get(&id));
            let mut explained = self
                .explain(&mut reader, detection, rule, kept, filter.as_ref(), now)
                .await;
            explained
                .0
                .facts
                .insert("isOpening".to_string(), json!(index == 0));
            if let Some(error) = explained.1 {
                matches.failed.insert("Events");
                tracing::error!("Security case matches: {error}");
            }
            matches.detections.push(explained.0);
        }
        Ok(Some(matches))
    }

    /// One detection, with its rule and what it matched, and why its events could not be read
    /// (`explain`).
    async fn explain(
        &self,
        reader: &mut RuleReader<'_>,
        detection: &PgRow,
        rule: Option<&PgRow>,
        kept: Option<&MatchedEvents>,
        filter: Option<&TelemetryServiceFilter>,
        now: DateTime<Utc>,
    ) -> (MatchedDetection, Option<String>) {
        let text = |column: &str| text_of(detection, column).unwrap_or("").to_string();
        let at = |column: &str| detection.get(column).and_then(date_of);
        let group_value = text("groupValue").trim().to_string();
        let mut lookup = None;
        let mut rule_facts = Value::Null;
        if let Some(rule) = rule {
            let definition = self.definition(reader, rule).await;
            rule_facts = rule_json(rule, definition.as_ref());
            lookup = definition.and_then(|definition| {
                rule_lookup(
                    rule,
                    &definition,
                    &group_value,
                    (at("firstSeenAt"), at("lastSeenAt")),
                    now,
                )
            });
        }
        let lookup = lookup.or_else(|| fallback(detection, now));
        let count = |column: &str| read_number(detection.get(column));
        let event_count = count("eventCount").max(0);
        let mut facts = object([
            ("id", json!(id_of(detection, "_id"))),
            ("source", json!(text("source"))),
            ("title", json!(text("title"))),
            ("severity", json!(text("severity"))),
            ("groupValue", json!(group_value)),
            ("ruleName", json!(text("ruleName"))),
            ("eventCount", json!(event_count)),
            ("fireCount", json!(count("fireCount").max(1))),
            ("firstSeenAt", json!(at("firstSeenAt").map(iso))),
            ("lastSeenAt", json!(at("lastSeenAt").map(iso))),
            ("sampleMessage", json!(text("sampleMessage"))),
            ("rule", rule_facts),
        ]);
        for column in ["threatIntelFeedId", "securityEventConnectionId"] {
            let id = id_of(detection, column).unwrap_or_default();
            facts.insert(column.to_string(), json!(id));
        }
        let basis = lookup.as_ref().map_or("NamedEntities", |lookup| lookup.basis);
        facts.insert("basis".to_string(), json!(basis));
        let window = lookup.as_ref().map(|lookup| lookup.window);
        let mut matched = Matched {
            window: None,
            ..Matched::default()
        };
        let mut failure = None;
        if let Some(kept) = kept.filter(|kept| !kept.events.is_empty()) {
            matched = Matched::kept(kept, filter, event_count, now);
            matched.window = window;
        } else if let (Some(lookup), Some(filter)) = (&lookup, filter) {
            matched.window = window;
            match self.read_events(lookup, filter).await {
                Ok(read) => {
                    matched = Matched {
                        window,
                        ..read
                    }
                }
                Err(error) => failure = Some(error),
            }
        }
        facts.insert(
            "windowStart".to_string(),
            json!(matched.window.map(|window| iso(window.start))),
        );
        facts.insert(
            "windowEnd".to_string(),
            json!(matched.window.map(|window| iso(window.end))),
        );
        for (key, value) in [
            ("isKept", json!(matched.is_kept)),
            ("keptPastRetentionCount", json!(matched.past_retention)),
            ("hiddenEventCount", json!(matched.hidden)),
            ("matchedEventCount", json!(matched.count)),
            ("outcomes", json!(matched.outcomes)),
        ] {
            facts.insert(key.to_string(), value);
        }
        let detection = MatchedDetection {
            facts,
            events: matched.events,
        };
        (detection, failure)
    }

    async fn definition(
        &self,
        reader: &mut RuleReader<'_>,
        rule: &PgRow,
    ) -> Option<DetectionRuleDefinition> {
        let id = id_of(rule, "_id").and_then(|id| Uuid::parse_str(&id).ok());
        let yaml = text_of(rule, "sigmaRuleYaml").unwrap_or("");
        let definition = match reader.parse(id, yaml).await {
            Ok(definition) => reader.bind(definition).await,
            Err(error) => Err(error),
        };
        definition
            .map_err(|error| tracing::debug!("Security case matches: a rule did not read: {error}"))
            .ok()
    }

    /// The events `lookup` finds that the asker reads, and how many each request outcome had
    /// (`readEvents`).
    async fn read_events(
        &self,
        lookup: &Lookup,
        filter: &TelemetryServiceFilter,
    ) -> Result<Matched, String> {
        let Some(clickhouse) = self.clickhouse else {
            return Err("the security events are not reachable from this process".to_string());
        };
        let statement = |columns: &str, end: &str| {
            let mut stmt = Statement::from_sql(format!("SELECT {columns} FROM "));
            stmt.push_identifier(clickhouse.database());
            stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, self.project_id.to_string());
            for (comparison, at) in [(">=", lookup.window.start), ("<=", lookup.window.end)] {
                stmt.push_sql(&format!(" AND time {comparison} "));
                stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
            }
            stmt.push_sql(" AND (");
            stmt.append(&lookup.condition);
            stmt.push_sql(")");
            if lookup.without_findings {
                stmt.push_sql(&format!(" AND classUid NOT IN ({FINDING_CLASSES})"));
            }
            push_event_filter(&mut stmt, filter);
            stmt.push_sql(end);
            stmt
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(15),
            ..QuerySettings::interactive()
        };
        let read = |stmt: Statement| {
            let settings = settings.clone();
            async move {
                clickhouse
                    .query_statement_json_values(&stmt, &settings)
                    .await
                    .map_err(|error| format!("a detection's events could not be read: {error}"))
            }
        };
        let columns = SNAPSHOT_COLUMNS.join(", ");
        let (events, outcomes) = tokio::try_join!(
            read(statement(
                &columns,
                &format!(" ORDER BY time ASC LIMIT {MAX_EVENTS}")
            )),
            read(statement(
                "requestOutcome, count() AS matched",
                " GROUP BY requestOutcome"
            )),
        )?;
        let mut matched = Matched::default();
        for row in &events {
            let event = row.as_object().and_then(build_matched_event);
            matched.events.extend(event);
        }
        let mut count = 0;
        for row in &outcomes {
            let outcome = row.get("requestOutcome").and_then(Value::as_str);
            let of_outcome = u64::try_from(read_number(row.get("matched"))).unwrap_or(0);
            if of_outcome > 0 {
                *matched
                    .outcomes
                    .entry(outcome.unwrap_or("").to_string())
                    .or_insert(0) += of_outcome;
                count += of_outcome;
            }
        }
        matched.count = Some(count.max(matched.events.len() as u64));
        Ok(matched)
    }
}

/// What a detection matched.
#[derive(Debug, Clone, Default)]
struct Matched {
    window: Option<Window>,
    events: Vec<Map<String, Value>>,
    is_kept: bool,
    past_retention: usize,
    hidden: usize,
    count: Option<u64>,
    outcomes: BTreeMap<String, u64>,
}

impl Matched {
    /// What it kept, as far as the asker reads it (`getKeptEventsForReader`).
    fn kept(
        kept: &MatchedEvents,
        filter: Option<&TelemetryServiceFilter>,
        event_count: i64,
        now: DateTime<Utc>,
    ) -> Self {
        let events: Vec<Map<String, Value>> = kept
            .events
            .iter()
            .filter(|event| filter.is_some_and(|filter| may_read(event, filter)))
            .cloned()
            .collect();
        let is_past = |event: &&Map<String, Value>| {
            event
                .get("retentionDate")
                .and_then(date_of)
                .is_some_and(|date| date <= now)
        };
        Self {
            window: None,
            is_kept: true,
            past_retention: events.iter().filter(is_past).count(),
            hidden: kept.events.len() - events.len(),
            count: Some(
                u64::try_from(event_count)
                    .unwrap_or(0)
                    .max(kept.events.len() as u64),
            ),
            outcomes: kept.outcomes.clone(),
            events,
        }
    }
}

/// The minutes of one run of a rule (`getRuleWindowInMinutes`).
fn rule_window(rule: &PgRow) -> i64 {
    read_number(rule.get("evaluationIntervalInMinutes")).max(1)
}

fn rule_lookup(
    rule: &PgRow,
    definition: &DetectionRuleDefinition,
    group_value: &str,
    (first, last): (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
    now: DateTime<Utc>,
) -> Option<Lookup> {
    let group_by = text_of(rule, "groupByField").unwrap_or("").trim();
    let (basis, condition) = rule_condition(definition, group_by, group_value)
        .map_err(|error| tracing::debug!("Security case matches: a rule did not compile: {error}"))
        .ok()??;
    let window = match definition {
        DetectionRuleDefinition::Single { .. } => {
            Window::around(first, last, Some(rule_window(rule)), now)
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => Window::of_correlation(
            Correlation { correlation, steps },
            rule_window(rule),
            first,
            last,
            now,
        ),
    }?;
    Some(Lookup {
        basis,
        condition,
        window,
        without_findings: false,
    })
}

/// What the API says of a detection's rule (`toMatchRule`).
fn rule_json(rule: &PgRow, definition: Option<&DetectionRuleDefinition>) -> Value {
    let text = |column: &str| text_of(rule, column).unwrap_or("").to_string();
    let mut description = text("description");
    if let (true, Some(DetectionRuleDefinition::Single { rule, .. })) =
        (description.is_empty(), definition)
    {
        description.clone_from(&rule.description);
    }
    json!({
        "id": id_of(rule, "_id"),
        "name": text("name"),
        "description": description,
        "isEnabled": rule.get("isEnabled") != Some(&Value::Bool(false)),
        "isRealTime": rule.get("isRealTime") == Some(&Value::Bool(true)),
        "isCorrelation": matches!(definition, Some(DetectionRuleDefinition::Correlation { .. })),
        "threshold": read_number(rule.get("matchCountThreshold")).max(1),
        "groupByField": text("groupByField").trim(),
        "distinctCountField": text("distinctCountField").trim(),
        "windowInMinutes": rule_window(rule),
        "sigmaRuleYaml": text("sigmaRuleYaml"),
    })
}
