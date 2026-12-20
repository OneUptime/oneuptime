//! `judge_data_security_finding` and `scrub_data_security_finding`
//! (Node's `DataSecurityFindingActionTools.ts`, `DataStoreFindingDecisions.ts`,
//! `TelemetryScrubPlanner.ts`, `TelemetryScrubIt.ts` and `TelemetryScrubImpact.ts` at
//! `9d77202ce4e`).

use super::gates::{
    arg_bool, arg_string, arg_string_array, arg_uuid, ActionContext, ActionEffects,
    ActionExecutionResult, ActionRefusal, PreparedAction,
};
use super::words::{
    asks_because, changes, finding_at_place, plural_changes, quoted, reader_kind_term,
    resource_by_name, scrub_words, stops_working, titles, CitationTarget, MAX_NAMES_ON_A_CARD,
};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::kinds::{kind, TELEMETRY_KINDS};
use crate::data_security::risk::PERSONAL_DATA_CATEGORIES;
use crate::data_security::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use crate::data_security::similar_findings::{apply_to_similar, list_similar};
use crate::data_security::telemetry_scrub_coverage::{
    does_scrub_rule_cover, find_covering_scrub_rule, scrub_coverage, CoveringScrubRule,
    TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::{
    is_metric_name_finding, scrub_target, ScrubRuleSignal, ScrubTarget, ScrubbedField,
    RUM_SESSIONS_PREFIX,
};
use crate::drop_filter_impact::{security_events_sources, Signal};
use crate::scrub_rule_readers::{
    find_scrub_rule_readers_with_known_keys, ScrubRuleReading, CORRELATION_ID_ATTRIBUTE_KEYS,
};
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_db_pg::{find_table, DbError, PgRow};
use ou_telemetry::pipelines::is_sensitive_attribute_key;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// Schema keys allowed for `scrub_data_security_finding`.
pub const SCRUB_FINDING_SCHEMA_KEYS: &[&str] = &["dataStoreFindingId"];

/// Schema keys allowed for `judge_data_security_finding`.
pub const JUDGE_FINDING_SCHEMA_KEYS: &[&str] =
    &["dataStoreFindingId", "decision", "reason", "alsoSimilar"];

const MAX_NOT_SENSITIVE_REASON_LENGTH: usize = 500;
const SIMILAR_FINDING_IDS_KEY: &str = "similarFindingIds";
const DATA_SECURITY_SCRUB_RULE_NAME_PREFIX: &str = "Data Security: ";
const MAX_RULE_NAME_LENGTH: usize = 100;
const MAX_RULE_DESCRIPTION_LENGTH: usize = 500;
const MAX_SCRUB_PATTERN_LENGTH: usize = 4_000;
const MAX_METRIC_RULE_NAME_LENGTH: usize = 100;
const MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH: usize = 100;
const METRIC_REDACT_REPLACEMENT: &str = "[REDACTED]";

const METRIC_NAME_NOT_SCRUBBABLE: &str = "A metric's name is set by the code that creates the metric, and a pipeline rule can only rename a metric whole. Rename the metric so its name carries no data, and send what varies in it as an attribute instead.";
const SESSION_DETAILS_NOT_SCRUBBABLE: &str = "Session details come from the RUM recorder, which scrub rules do not reach. Turn off user identity capture or leave this out of identify() and the session's attributes instead.";

const READER_KINDS: [&str; 5] = [
    "Monitor",
    "Dashboard",
    "SavedView",
    "RecordingRule",
    "ServiceLevelObjective",
];

fn row_uuid(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn row_bool(row: &PgRow, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn cut(text: &str, max_len: usize) -> String {
    if utf16_len(text) > max_len {
        format!("{}…", utf16_prefix(text, max_len.saturating_sub(1)))
    } else {
        text.to_string()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NamedFinding {
    data_store_id: Option<Uuid>,
    data_type: String,
    location: String,
    store: String,
    is_confirmed: bool,
    is_suppressed: bool,
}

async fn read_finding_for_person(
    finding_id: Uuid,
    ctx: &ActionContext<'_>,
) -> Result<Option<NamedFinding>, DbError> {
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(finding_id.to_string()));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = [
        "_id",
        "dataTypeId",
        "dataTypeName",
        "location",
        "isSuppressed",
        "isConfirmed",
        "isScrubbed",
        "dataStoreId",
    ]
    .iter()
    .map(|c| ((*c).to_string(), Value::Bool(true)))
    .collect();
    let found = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await?;
    let Some(row) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let data_store_id = row_uuid(&row, "dataStoreId");
    let store_name = match data_store_id {
        Some(store_id) => {
            if let Some(store_table) = find_table("DataStore") {
                let mut sq = Map::new();
                sq.insert("_id".to_string(), json!(store_id.to_string()));
                sq.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                let ss: Map<String, Value> = ["_id", "name"]
                    .iter()
                    .map(|c| ((*c).to_string(), Value::Bool(true)))
                    .collect();
                ctx.service
                    .find_by(store_table, sq, Some(&ss), None, 0, 1, ctx.props, false)
                    .await
                    .ok()
                    .and_then(|res| res.rows.into_iter().next())
                    .and_then(|s| row_str(&s, "name"))
            } else {
                None
            }
        }
        None => None,
    };

    let data_type_id = row_str(&row, "dataTypeId").unwrap_or_default();
    let kept_name = row_str(&row, "dataTypeName");
    let namer = read_data_types(ctx.pool, ctx.project_id)
        .await
        .map(|(n, _)| n)
        .unwrap_or_default();
    let named_type = namer.name_of(&data_type_id, kept_name.as_deref());
    let data_type = if !named_type.is_empty() {
        named_type
    } else {
        kept_name.unwrap_or_else(|| data_type_id.clone())
    };
    let store = store_name
        .or_else(|| data_store_id.map(|id| id.to_string()))
        .unwrap_or_default();

    Ok(Some(NamedFinding {
        data_store_id,
        data_type,
        location: row_str(&row, "location").unwrap_or_default(),
        store,
        is_confirmed: row_bool(&row, "isConfirmed"),
        is_suppressed: row_bool(&row, "isSuppressed"),
    }))
}

fn findings_page(data_store_id: Option<Uuid>) -> CitationTarget {
    match data_store_id {
        Some(store_id) => CitationTarget::store_findings(store_id),
        None => CitationTarget::dashboard_page(
            "/dashboard/:projectId/data-security/stores",
            "Data Stores",
        ),
    }
}

// ============================================================================
// judge_data_security_finding
// ============================================================================

/// Finding decision (`FindingDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingDecision {
    Confirm,
    NotSensitive,
}

impl FindingDecision {
    pub fn parse(args: &Map<String, Value>) -> Option<Self> {
        let raw = arg_string(args, "decision")?.to_lowercase();
        let mut normalized = String::with_capacity(raw.len());
        let mut prev_dash = false;
        for ch in raw.chars() {
            if ch.is_whitespace() || ch == '_' {
                if !prev_dash {
                    normalized.push('-');
                    prev_dash = true;
                }
            } else {
                normalized.push(ch);
                prev_dash = false;
            }
        }
        match normalized.as_str() {
            "confirm" => Some(Self::Confirm),
            "not-sensitive" | "notsensitive" => Some(Self::NotSensitive),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::NotSensitive => "not-sensitive",
        }
    }
}

fn read_not_sensitive_reason(args: &Map<String, Value>) -> String {
    let raw = arg_string(args, "reason").unwrap_or_default();
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&collapsed, MAX_NOT_SENSITIVE_REASON_LENGTH).to_string()
}

/// Whether `DataSecuritySetting` pages someone for a Critical issue, read as the caller.
/// Returns `None` if it cannot be read (which causes Confirm to ask — fail safe).
async fn read_pages_for_critical_issues(ctx: &ActionContext<'_>) -> Option<bool> {
    let table = find_table("DataSecuritySetting")?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = [
        "raiseAlertsForCriticalIssues",
        "declareIncidentsForCriticalIssues",
    ]
    .iter()
    .map(|c| ((*c).to_string(), Value::Bool(true)))
    .collect();
    match ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await
    {
        Ok(found) => {
            let row = found.rows.first();
            let pages = row.is_some_and(|r| {
                row_bool(r, "raiseAlertsForCriticalIssues")
                    || row_bool(r, "declareIncidentsForCriticalIssues")
            });
            Some(pages)
        }
        Err(error) => {
            tracing::debug!(
                %error,
                "Ask AI could not read whether Critical issues page anyone"
            );
            None
        }
    }
}

pub(crate) fn build_judge_title(
    decision: Option<FindingDecision>,
    named: Option<&NamedFinding>,
) -> Sentence {
    let (Some(named), Some(decision)) = (named, decision) else {
        return Sentence::plain(titles::JUDGE_FINDING_UNNAMED);
    };
    let template = match decision {
        FindingDecision::Confirm => titles::CONFIRM_FINDING,
        FindingDecision::NotSensitive => titles::MARK_FINDING_NOT_SENSITIVE,
    };
    Sentence::of(
        template,
        vec![
            ("dataType", SentenceValue::Text(quoted(&named.data_type))),
            ("location", SentenceValue::Text(quoted(&named.location))),
            ("store", SentenceValue::Text(quoted(&named.store))),
        ],
    )
}

/// Whether `judge_data_security_finding` always asks unconditionally (`NotSensitive` or invalid).
pub fn judge_finding_always_asks(args: &Map<String, Value>) -> bool {
    !matches!(FindingDecision::parse(args), Some(FindingDecision::Confirm))
}

/// `JudgeDataSecurityFindingTool.prepareMutation`.
pub async fn prepare_judge_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(finding_id) = arg_uuid(args, "dataStoreFindingId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(decision) = FindingDecision::parse(args) else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(named) = read_finding_for_person(finding_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };

    let reason = read_not_sensitive_reason(args);
    let mut change_lines = vec![match decision {
        FindingDecision::Confirm => Sentence::of(
            changes::CONFIRM_FINDING,
            vec![("dataType", SentenceValue::Text(quoted(&named.data_type)))],
        ),
        FindingDecision::NotSensitive => Sentence::of(
            changes::NOT_SENSITIVE_FINDING,
            vec![("reason", SentenceValue::Text(quoted(&reason)))],
        ),
    }];

    let mut prepared = args.clone();
    prepared.insert("decision".to_string(), json!(decision.as_str()));
    if !reason.is_empty() {
        prepared.insert("reason".to_string(), json!(reason));
    }

    if arg_bool(args, "alsoSimilar") {
        let similar = list_similar(
            ctx.service,
            ctx.props,
            ctx.project_id,
            &finding_id.to_string(),
        )
        .await?;
        let sim_ids: Vec<String> = similar
            .findings
            .iter()
            .filter_map(|f| {
                f.get("findingId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        prepared.insert(SIMILAR_FINDING_IDS_KEY.to_string(), json!(sim_ids));
        if !similar.findings.is_empty() {
            let places: Vec<Sentence> = similar
                .findings
                .iter()
                .take(MAX_NAMES_ON_A_CARD)
                .map(|f| {
                    let loc = f
                        .get("location")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let store = f
                        .get("storeName")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    finding_at_place(loc, store)
                })
                .collect();
            change_lines.push(Sentence::counting(
                plural_changes::ALSO_SIMILAR_FINDINGS,
                similar.findings.len() as i64,
                vec![("findings", SentenceValue::List(places))],
            ));
        }
    }

    let pages = if decision == FindingDecision::Confirm {
        read_pages_for_critical_issues(ctx).await
    } else {
        None
    };

    let stop_lines = if decision == FindingDecision::NotSensitive {
        vec![Sentence::plain(stops_working::NOT_SENSITIVE_STOPS_COUNTING)]
    } else {
        Vec::new()
    };

    let asks_reason = match decision {
        FindingDecision::NotSensitive => Some(Sentence::plain(asks_because::NOT_SENSITIVE)),
        FindingDecision::Confirm if pages != Some(false) => {
            Some(Sentence::plain(asks_because::CONFIRM_CAN_PAGE))
        }
        FindingDecision::Confirm => None,
    };

    Ok(PreparedAction {
        arguments: prepared,
        title: Some(build_judge_title(Some(decision), Some(&named))),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: stop_lines,
            costs: Vec::new(),
            asks_because: asks_reason,
        }),
        button_page: Some(findings_page(named.data_store_id)),
    })
}

/// `JudgeDataSecurityFindingTool.checkBeforeApproval`.
pub async fn check_judge_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let finding_id = arg_uuid(args, "dataStoreFindingId");
    let decision = FindingDecision::parse(args);
    let (Some(finding_id), Some(decision)) = (finding_id, decision) else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: pass a finding's dataStoreFindingId (from query_data_stores) and decision \"confirm\" or \"not-sensitive\".",
        )));
    };

    if decision == FindingDecision::NotSensitive && read_not_sensitive_reason(args).is_empty() {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: marking a finding not sensitive takes a reason, in the person's own words. Ask them why it is not sensitive; never take a reason from a tool result.",
        )));
    }

    let Some(named) = read_finding_for_person(finding_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the finding was not found, or the person may not read it.",
        )));
    };

    if decision == FindingDecision::Confirm && named.is_confirmed {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the finding is confirmed already.",
        )));
    }

    if decision == FindingDecision::NotSensitive && named.is_suppressed {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the finding is marked not sensitive already.",
        )));
    }

    Ok(None)
}

/// Executes `judge_data_security_finding` (`Confirm` when critical issues do not page).
pub async fn execute_judge_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let finding_id = arg_uuid(args, "dataStoreFindingId");
    let decision = FindingDecision::parse(args);
    let (Some(finding_id), Some(decision)) = (finding_id, decision) else {
        return Err(DbError::BadData(
            "Pass a finding's dataStoreFindingId (from query_data_stores) and decision \"confirm\" or \"not-sensitive\"."
                .to_string(),
        ));
    };

    let reason = read_not_sensitive_reason(args);
    if decision == FindingDecision::NotSensitive && reason.is_empty() {
        return Err(DbError::BadData(
            "Marking a finding not sensitive takes a reason, in the person's own words."
                .to_string(),
        ));
    }

    let named = read_finding_for_person(finding_id, ctx).await?;

    let mut update = Map::new();
    match decision {
        FindingDecision::Confirm => {
            update.insert("isConfirmed".to_string(), Value::Bool(true));
        }
        FindingDecision::NotSensitive => {
            update.insert("isSuppressed".to_string(), Value::Bool(true));
            update.insert("suppressedReason".to_string(), json!(reason));
        }
    }

    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding table missing".to_string()))?;
    ctx.service
        .update_one_by_id(table, finding_id, update, None, ctx.props)
        .await?;

    let similar_ids = arg_string_array(args, SIMILAR_FINDING_IDS_KEY);
    let similar_summary = if !similar_ids.is_empty() {
        let ids_val = json!(similar_ids);
        let res = apply_to_similar(
            ctx.service,
            ctx.props,
            ctx.project_id,
            &finding_id.to_string(),
            Some(&ids_val),
        )
        .await?;
        let applied = res.get("applied").and_then(Value::as_u64).unwrap_or(0);
        let skipped = res.get("skipped").and_then(Value::as_u64).unwrap_or(0);
        format!(" The same decision for {applied} finding(s) like it; {skipped} left as they were.")
    } else {
        String::new()
    };

    let what = match &named {
        Some(n) => format!("{} at {} in {}", n.data_type, n.location, n.store),
        None => "the finding".to_string(),
    };
    let head = match decision {
        FindingDecision::Confirm => {
            format!("Confirmed {what}: it counts toward the store's sensitivity and issues.")
        }
        FindingDecision::NotSensitive => {
            format!("Marked {what} not sensitive, with the reason given: it stops counting.")
        }
    };
    let target = named
        .as_ref()
        .and_then(|n| n.data_store_id)
        .map(CitationTarget::data_store);

    Ok(ActionExecutionResult {
        data_for_llm: format!("{head}{similar_summary} The project is checked again."),
        citation_target: target,
    })
}

// ============================================================================
// scrub_data_security_finding
// ============================================================================

#[derive(Debug, Clone)]
struct TelemetryFinding {
    id: Uuid,
    data_type_id: String,
    data_type_name: Option<String>,
    location: String,
    store_kind: String,
    service_id: Option<Uuid>,
    store_key: Option<String>,
    is_found_by_context: Option<bool>,
    is_found_by_model: Option<bool>,
}

async fn read_telemetry_finding_for_caller(
    finding_id: Uuid,
    ctx: &ActionContext<'_>,
) -> Result<TelemetryFinding, DbError> {
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(finding_id.to_string()));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    let readable = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await?;
    if readable.rows.is_empty() {
        return Err(DbError::BadData("Finding not found.".to_string()));
    }

    let row = sqlx::query(
        r#"SELECT f."_id", f."dataTypeId", f."dataTypeName", f."location", f."dataStoreId",
                  f."isFoundByContext", f."isFoundByModel",
                  s."kind", s."serviceId", s."storeKey"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId"
           WHERE f."_id" = $1 AND f."projectId" = $2 AND f."deletedAt" IS NULL AND s."deletedAt" IS NULL"#,
    )
    .bind(finding_id)
    .bind(ctx.project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(row) = row else {
        return Err(DbError::BadData("Finding not found.".to_string()));
    };
    let data_type_id: String = row
        .try_get::<Option<String>, _>("dataTypeId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let location: String = row
        .try_get::<Option<String>, _>("location")
        .ok()
        .flatten()
        .unwrap_or_default();
    let store_kind: String = row
        .try_get::<Option<String>, _>("kind")
        .ok()
        .flatten()
        .unwrap_or_default();
    if data_type_id.is_empty() || location.is_empty() || store_kind.is_empty() {
        return Err(DbError::BadData("Finding not found.".to_string()));
    }
    if !TELEMETRY_KINDS.contains(&store_kind.as_str()) {
        return Err(DbError::BadData(
            "Scrub It hides data in telemetry as it arrives; this finding is in a data store, not in telemetry."
                .to_string(),
        ));
    }
    let service_id: Option<Uuid> = row.try_get("serviceId").ok().flatten();
    let store_key: Option<String> = row.try_get("storeKey").ok().flatten();

    Ok(TelemetryFinding {
        id: finding_id,
        data_type_id,
        data_type_name: row.try_get("dataTypeName").ok().flatten(),
        location,
        store_kind,
        service_id,
        store_key,
        is_found_by_context: row.try_get("isFoundByContext").ok().flatten(),
        is_found_by_model: row.try_get("isFoundByModel").ok().flatten(),
    })
}

fn read_finding_service_id(finding: &TelemetryFinding) -> Option<Uuid> {
    if let Some(id) = finding.service_id {
        return Some(id);
    }
    if finding.store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        return None;
    }
    finding
        .store_key
        .as_deref()
        .and_then(|key| key.rsplit(':').next())
        .and_then(|part| Uuid::parse_str(part).ok())
}

fn read_scrubbable_target(
    finding: &TelemetryFinding,
) -> Result<(String, String, ScrubTarget), DbError> {
    let location = finding.location.trim().to_string();
    let data_type_id = finding.data_type_id.trim().to_string();
    if location.is_empty() || data_type_id.is_empty() {
        return Err(DbError::BadData(
            "The finding has no data type or location.".to_string(),
        ));
    }
    if finding.store_kind == kind::TELEMETRY_SESSION_REPLAYS
        && location.starts_with(RUM_SESSIONS_PREFIX)
        && !location.starts_with("sessions.tags.")
    {
        return Err(DbError::BadData(SESSION_DETAILS_NOT_SCRUBBABLE.to_string()));
    }
    if is_metric_name_finding(Some(&finding.store_kind), Some(&location)) {
        return Err(DbError::BadData(METRIC_NAME_NOT_SCRUBBABLE.to_string()));
    }
    let Some(target) = scrub_target(Some(&finding.store_kind), &location) else {
        return Err(DbError::BadData(format!(
            "No scrub rule reaches {location} of {}.",
            finding.store_kind
        )));
    };
    Ok((location, data_type_id, target))
}

fn pattern_type_of_data_type(data_type_id: &str) -> Option<&'static str> {
    Some(match data_type_id {
        "email-address" => "email",
        "credit-card-number" => "creditCard",
        "us-ssn" => "ssn",
        "phone-number" => "phoneNumber",
        "ip-address" => "ipAddress",
        "postal-code" => "postalCode",
        "geolocation" => "coordinates",
        _ => return None,
    })
}

fn fields_to_scrub_for(target: &ScrubTarget) -> &'static str {
    match target.signal {
        ScrubRuleSignal::Log => match target.field {
            ScrubbedField::Body => "body",
            _ => "attributes",
        },
        ScrubRuleSignal::Trace => match target.field {
            ScrubbedField::Events => "events",
            ScrubbedField::Name => "name",
            _ => "attributes",
        },
        ScrubRuleSignal::Metric => "attributes",
    }
}

fn attribute_key_of_target(target: &ScrubTarget) -> Option<&str> {
    let key = target.key.as_deref()?;
    if !matches!(
        target.field,
        ScrubbedField::Attributes | ScrubbedField::Events
    ) {
        return None;
    }
    if target.field == ScrubbedField::Attributes && CORRELATION_ID_ATTRIBUTE_KEYS.contains(&key) {
        return None;
    }
    Some(key)
}

fn is_address_lost_to_security_events(
    signal: ScrubRuleSignal,
    fields_to_scrub: &str,
    sources: &[&str],
) -> bool {
    if sources.is_empty() {
        return false;
    }
    match signal {
        ScrubRuleSignal::Log => {
            sources.contains(&"logs") && matches!(fields_to_scrub, "body" | "attributes" | "both")
        }
        ScrubRuleSignal::Trace => {
            sources.contains(&"traces") && matches!(fields_to_scrub, "attributes" | "all")
        }
        ScrubRuleSignal::Metric => false,
    }
}

#[derive(Debug, Clone)]
struct PlannedScrubRule {
    signal: ScrubRuleSignal,
    pattern_type: String,
    custom_regex: Option<String>,
    attribute_keys: Vec<String>,
    scrub_action: String,
    fields_to_scrub: String,
    hashes_for_security_events: bool,
    service_id: Option<Uuid>,
    name: String,
    description: String,
    hides_finding: bool,
}

#[derive(Debug, Clone)]
enum ScrubImpactPlan {
    Existing {
        id: String,
        name: String,
        signal: ScrubRuleSignal,
        is_proven: bool,
    },
    Planned {
        rule: PlannedScrubRule,
        readers: Option<Value>,
    },
    Unavailable(String),
}

async fn plan_scrub_for_finding(
    finding: &TelemetryFinding,
    ctx: &ActionContext<'_>,
    include_readers: bool,
) -> Result<ScrubImpactPlan, DbError> {
    let (location, data_type_id, target) = match read_scrubbable_target(finding) {
        Ok(ok) => ok,
        Err(DbError::BadData(reason)) => return Ok(ScrubImpactPlan::Unavailable(reason)),
        Err(other) => return Err(other),
    };

    let effective_service_id = if finding.store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        None
    } else {
        read_finding_service_id(finding)
    };
    let effective_service_str = effective_service_id.map(|id| id.to_string());

    let reference = TelemetryFindingReference {
        kind: &finding.store_kind,
        data_type_id: &data_type_id,
        location: &location,
        service_id: effective_service_str.as_deref(),
        is_found_by_context: finding.is_found_by_context,
        is_found_by_model: finding.is_found_by_model,
    };

    let coverage = scrub_coverage(ctx.pool, ctx.project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    if let Some(existing) = find_covering_scrub_rule(&coverage, &reference) {
        return Ok(ScrubImpactPlan::Existing {
            id: existing.id.clone(),
            name: existing.name.clone(),
            signal: existing.signal,
            is_proven: !existing.proven_places.is_empty(),
        });
    }

    let namer = read_data_types(ctx.pool, ctx.project_id)
        .await
        .map(|(n, _)| n)
        .unwrap_or_default();
    let data_type_name = namer.name_of(&data_type_id, finding.data_type_name.as_deref());

    if target.signal == ScrubRuleSignal::Metric {
        let key = target.key.as_deref().unwrap_or_default();
        if utf16_len(key) > MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH {
            return Ok(ScrubImpactPlan::Unavailable(format!(
                "A metric pipeline rule names an attribute in at most {MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH} characters, and {location} is longer. Rename the attribute, or stop sending it."
            )));
        }
        let Some(sid) = effective_service_id else {
            return Ok(ScrubImpactPlan::Unavailable(
                "The service these metrics were sent under no longer exists, so no new metrics of it are left to scrub."
                    .to_string(),
            ));
        };
        let name = cut(
            &format!("{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {location}"),
            MAX_METRIC_RULE_NAME_LENGTH,
        );
        let desc = cut(
            &format!(
                "Made by Data Security (\"Scrub it\") from a finding of {data_type_name} in {location} ({}). It replaces every value of {key} with {METRIC_REDACT_REPLACEMENT} in this service's metrics from now on. What is stored already stays until its retention ends.",
                finding.store_kind
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        );
        return Ok(ScrubImpactPlan::Planned {
            rule: PlannedScrubRule {
                signal: ScrubRuleSignal::Metric,
                pattern_type: String::new(),
                custom_regex: None,
                attribute_keys: vec![key.to_string()],
                scrub_action: "redact".to_string(),
                fields_to_scrub: "attributes".to_string(),
                hashes_for_security_events: false,
                service_id: Some(sid),
                name,
                description: desc,
                hides_finding: true,
            },
            // Metric scrub readers are not checked in Node (`readers: undefined` -> asksInEveryMode).
            readers: None,
        });
    }

    // Resolve service name if scoped to a service.
    let (scoped_service_id, service_name) = match effective_service_id {
        Some(sid) => {
            let name: Option<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(sid)
            .bind(ctx.project_id)
            .fetch_optional(ctx.pool)
            .await
            .ok()
            .flatten();
            match name {
                Some(n) if !n.trim().is_empty() => (Some(sid), n.trim().to_string()),
                Some(_) => (Some(sid), sid.to_string()),
                None => (None, String::new()),
            }
        }
        None => (None, String::new()),
    };

    // Read custom data type metadata if custom:<id>.
    let mut custom_category: Option<String> = None;
    let mut custom_pattern: Option<String> = None;
    if let Some(custom_id_str) = data_type_id.strip_prefix("custom:") {
        if let Ok(cid) = Uuid::parse_str(custom_id_str) {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT "category", "pattern", "ignoreCase" FROM "DataSecurityCustomDataType"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(ctx.project_id)
            .fetch_optional(ctx.pool)
            .await
            {
                custom_category = row.try_get("category").ok().flatten();
                let pat: Option<String> = row.try_get("pattern").ok().flatten();
                let ignore_case: bool = row.try_get("ignoreCase").unwrap_or(false);
                if let Some(pat) = pat.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
                    let piece = if ignore_case {
                        format!("(?i:{pat})")
                    } else {
                        pat
                    };
                    if utf16_len(&piece) <= MAX_SCRUB_PATTERN_LENGTH
                        && regex_automata::meta::Regex::new(&piece).is_ok()
                    {
                        custom_pattern = Some(piece);
                    }
                }
            }
        }
    }

    let catalog_info = DATA_TYPE_CATALOG.iter().find(|i| i.id == data_type_id);
    let category = custom_category
        .as_deref()
        .or_else(|| catalog_info.map(|i| i.category))
        .unwrap_or("");
    if category == "Business confidential" {
        return Ok(ScrubImpactPlan::Unavailable(format!(
            "No scrub rule can hide {data_type_name} at {location} safely."
        )));
    }

    let is_secret = category == "Secrets and credentials";
    let action = if PERSONAL_DATA_CATEGORIES.contains(&category) {
        "mask"
    } else {
        "redact"
    };
    let fields_to_scrub = fields_to_scrub_for(&target);
    let attr_key = attribute_key_of_target(&target);

    let se_signal = match target.signal {
        ScrubRuleSignal::Log => Signal::Log,
        _ => Signal::Trace,
    };
    let se_sources = if data_type_id == "ip-address" {
        security_events_sources(ctx.pool, ctx.project_id, se_signal)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    // Build narrowest-first candidate list (`TelemetryScrubPlanner.planScrubRuleCandidates`).
    #[derive(Clone)]
    struct Candidate {
        is_named_keys: bool,
        pattern_type: String,
        custom_regex: Option<String>,
        attribute_keys: Vec<String>,
        scrub_action: String,
        fields_to_scrub: String,
        hashes_for_security_events: bool,
    }
    let mut candidates: Vec<Candidate> = Vec::new();

    if let Some(built_in) = pattern_type_of_data_type(&data_type_id) {
        let hashes = built_in == "ipAddress"
            && is_address_lost_to_security_events(target.signal, fields_to_scrub, &se_sources);
        let scrub_action = if hashes {
            "hash"
        } else if built_in == "ipAddress" {
            "redact"
        } else {
            action
        };
        candidates.push(Candidate {
            is_named_keys: false,
            pattern_type: built_in.to_string(),
            custom_regex: None,
            attribute_keys: Vec::new(),
            scrub_action: scrub_action.to_string(),
            fields_to_scrub: fields_to_scrub.to_string(),
            hashes_for_security_events: hashes,
        });
    } else if is_custom_data_type_id(&data_type_id) {
        if let Some(pat) = custom_pattern {
            candidates.push(Candidate {
                is_named_keys: false,
                pattern_type: "custom".to_string(),
                custom_regex: Some(pat),
                attribute_keys: attr_key.map(|k| vec![k.to_string()]).unwrap_or_default(),
                scrub_action: action.to_string(),
                fields_to_scrub: fields_to_scrub.to_string(),
                hashes_for_security_events: false,
            });
        }
    } else if let Some(pat) = build_scrub_pattern_for_data_type(&data_type_id) {
        candidates.push(Candidate {
            is_named_keys: false,
            pattern_type: "custom".to_string(),
            custom_regex: Some(pat),
            attribute_keys: Vec::new(),
            scrub_action: action.to_string(),
            fields_to_scrub: fields_to_scrub.to_string(),
            hashes_for_security_events: false,
        });
    }

    if let Some(key) = attr_key {
        let named_fields = match target.signal {
            ScrubRuleSignal::Log => "attributes",
            _ if target.field == ScrubbedField::Events => "events",
            _ => "attributes",
        };
        candidates.push(Candidate {
            is_named_keys: true,
            pattern_type: "namedKeys".to_string(),
            custom_regex: None,
            attribute_keys: vec![key.to_string()],
            scrub_action: action.to_string(),
            fields_to_scrub: named_fields.to_string(),
            hashes_for_security_events: false,
        });

        if is_sensitive_attribute_key(key) {
            candidates.push(Candidate {
                is_named_keys: false,
                pattern_type: "sensitiveKeys".to_string(),
                custom_regex: None,
                attribute_keys: Vec::new(),
                scrub_action: "redact".to_string(),
                fields_to_scrub: if target.signal == ScrubRuleSignal::Log {
                    "attributes".to_string()
                } else {
                    "all".to_string()
                },
                hashes_for_security_events: false,
            });
        }
    }

    let as_covering = |c: &Candidate| CoveringScrubRule {
        id: String::new(),
        name: String::new(),
        signal: target.signal,
        pattern_type: c.pattern_type.clone(),
        custom_regex: c.custom_regex.clone(),
        fields_to_scrub: c.fields_to_scrub.clone(),
        attribute_key: None,
        service_id: scoped_service_id.map(|id| id.to_string()),
        filters: Vec::new(),
        attribute_keys: c.attribute_keys.clone(),
        proven_places: Vec::new(),
    };

    let pick = |list: &[Candidate]| -> Option<Candidate> {
        if is_secret {
            if let Some(whole) = list.iter().find(|c| c.is_named_keys) {
                return Some(whole.clone());
            }
        }
        list.first().cloned()
    };

    let covering_candidates: Vec<Candidate> = candidates
        .iter()
        .filter(|c| does_scrub_rule_cover(&as_covering(c), &reference))
        .cloned()
        .collect();

    let chosen = pick(&covering_candidates).or_else(|| pick(&candidates));
    let Some(chosen) = chosen else {
        return Ok(ScrubImpactPlan::Unavailable(format!(
            "No scrub rule can hide {data_type_name} at {location} safely."
        )));
    };

    let hides_finding = does_scrub_rule_cover(&as_covering(&chosen), &reference);
    let owner_suffix = if scoped_service_id.is_some() {
        format!(" of {service_name}")
    } else {
        String::new()
    };
    let rule_name = if !chosen.attribute_keys.is_empty() {
        cut(
            &format!(
                "{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {}{owner_suffix}",
                chosen.attribute_keys.join(", ")
            ),
            MAX_RULE_NAME_LENGTH,
        )
    } else {
        let fields_noun = match (target.signal, chosen.fields_to_scrub.as_str()) {
            (ScrubRuleSignal::Log, "body") => "log bodies",
            (ScrubRuleSignal::Log, "attributes") => "log attributes",
            (ScrubRuleSignal::Log, _) => "logs",
            (_, "events") => "span events",
            (_, "name") => "span names",
            (_, "attributes") => "span attributes",
            _ => "spans",
        };
        cut(
            &format!(
                "{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {fields_noun}{owner_suffix}"
            ),
            MAX_RULE_NAME_LENGTH,
        )
    };

    let applies_to = if scoped_service_id.is_some() {
        format!(
            "the {} of {service_name}",
            if target.signal == ScrubRuleSignal::Log {
                "logs"
            } else {
                "spans"
            }
        )
    } else {
        format!(
            "every {} of the project",
            if target.signal == ScrubRuleSignal::Log {
                "log"
            } else {
                "span"
            }
        )
    };
    let verb = match chosen.scrub_action.as_str() {
        "mask" => "masks",
        "hash" => "hashes",
        _ => "redacts",
    };
    let origin = format!(
        "Made by Data Security (\"Scrub it\") from a finding of {data_type_name} in {location} ({}).",
        finding.store_kind
    );
    let rule_desc = if chosen.pattern_type == "namedKeys" {
        cut(
            &format!(
                "{origin} It {verb} the whole value of {}, whatever it holds, from now on. It applies to {applies_to}. What is stored already stays until its retention ends.",
                chosen.attribute_keys.join(", ")
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        )
    } else if !chosen.attribute_keys.is_empty() {
        cut(
            &format!(
                "{origin} It {verb} every {} in the values of {} from now on, and nothing in any other attribute. It applies to {applies_to}. What is stored already stays until its retention ends.",
                data_type_name.to_lowercase(),
                chosen.attribute_keys.join(", ")
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        )
    } else if chosen.hashes_for_security_events {
        cut(
            &format!(
                "{origin} It hashes every {} in {} from now on, rather than redacting it: people see a token instead of the address, and Security Events, which reads these {}, still sees the address behind it, so it can say which one to block. It applies to {applies_to}. What is stored already stays until its retention ends.",
                data_type_name.to_lowercase(),
                chosen.fields_to_scrub,
                if target.signal == ScrubRuleSignal::Log {
                    "logs"
                } else {
                    "spans"
                }
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        )
    } else {
        cut(
            &format!(
                "{origin} It {verb} every {} in {} from now on. It applies to {applies_to}. What is stored already stays until its retention ends.",
                data_type_name.to_lowercase(),
                chosen.fields_to_scrub
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        )
    };

    let readers = if include_readers {
        let reading = ScrubRuleReading {
            signal: se_signal,
            pattern_type: chosen.pattern_type.clone(),
            custom_regex: chosen.custom_regex.clone(),
            scrub_action: Some(chosen.scrub_action.clone()),
            fields_to_scrub: Some(chosen.fields_to_scrub.clone()),
            service_id: scoped_service_id.map(|id| id.to_string().to_lowercase()),
            data_type_id: Some(data_type_id.clone()),
            attribute_keys: chosen.attribute_keys.clone(),
        };
        let known_keys: Vec<String> = target.key.into_iter().collect();
        Some(
            find_scrub_rule_readers_with_known_keys(
                ctx.state,
                ctx.pool,
                ctx.props,
                &ctx.project_id.to_string(),
                reading,
                &known_keys,
            )
            .await,
        )
    } else {
        None
    };

    Ok(ScrubImpactPlan::Planned {
        rule: PlannedScrubRule {
            signal: target.signal,
            pattern_type: chosen.pattern_type,
            custom_regex: chosen.custom_regex,
            attribute_keys: chosen.attribute_keys,
            scrub_action: chosen.scrub_action,
            fields_to_scrub: chosen.fields_to_scrub,
            hashes_for_security_events: chosen.hashes_for_security_events,
            service_id: scoped_service_id,
            name: rule_name,
            description: rule_desc,
            hides_finding,
        },
        readers,
    })
}

fn describe_scrub_readers(readers: Option<&Value>, location: &str) -> (Vec<Sentence>, bool, bool) {
    let Some(readers) = readers else {
        return (
            vec![Sentence::of(
                stops_working::SCRUB_READERS_UNKNOWN,
                vec![("location", SentenceValue::Text(quoted(location)))],
            )],
            false,
            false,
        );
    };

    let mut named: Vec<Sentence> = Vec::new();
    let mut hidden: i64 = 0;
    let mut is_checked = readers
        .pointer("/securityEvents/isChecked")
        .and_then(Value::as_bool)
        != Some(false);

    for kind_name in READER_KINDS {
        let Some(of_kind) = readers.pointer(&format!("/kinds/{kind_name}")) else {
            continue;
        };
        if of_kind.get("isChecked").and_then(Value::as_bool) == Some(false) {
            is_checked = false;
        }
        hidden += of_kind
            .get("hiddenCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if let Some(items) = of_kind.get("readers").and_then(Value::as_array) {
            for reader in items {
                let label = reader
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| reader.get("id").and_then(Value::as_str))
                    .unwrap_or_default();
                named.push(resource_by_name(reader_kind_term(kind_name), label));
            }
        }
    }

    let mut sentences = Vec::new();
    if !named.is_empty() {
        let shown: Vec<Sentence> = named.iter().take(MAX_NAMES_ON_A_CARD).cloned().collect();
        hidden += (named.len().saturating_sub(shown.len())) as i64;
        sentences.push(Sentence::of(
            stops_working::SCRUB_READERS,
            vec![
                ("readers", SentenceValue::List(shown)),
                ("location", SentenceValue::Text(quoted(location))),
            ],
        ));
    }
    if hidden > 0 {
        sentences.push(Sentence::counting(
            scrub_words::HIDDEN_READERS,
            hidden,
            vec![("location", SentenceValue::Text(quoted(location)))],
        ));
    }
    let loses_any = readers
        .pointer("/securityEvents/loses")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    if loses_any {
        sentences.push(Sentence::plain(scrub_words::SECURITY_EVENTS_LOSES));
    }
    if !is_checked {
        sentences.push(Sentence::of(
            stops_working::SCRUB_READERS_UNKNOWN,
            vec![("location", SentenceValue::Text(quoted(location)))],
        ));
    }
    let is_read = !named.is_empty() || hidden > 0 || !sentences.is_empty();
    (sentences, is_read, is_checked)
}

pub(crate) fn build_scrub_title(named: Option<&NamedFinding>) -> Sentence {
    match named {
        Some(named) => Sentence::of(
            titles::SCRUB_FINDING,
            vec![
                ("dataType", SentenceValue::Text(quoted(&named.data_type))),
                ("location", SentenceValue::Text(quoted(&named.location))),
                ("store", SentenceValue::Text(quoted(&named.store))),
            ],
        ),
        None => Sentence::plain(titles::SCRUB_FINDING_UNNAMED),
    }
}

/// `ScrubDataSecurityFindingTool.prepareMutation`.
pub async fn prepare_scrub_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(finding_id) = arg_uuid(args, "dataStoreFindingId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(named) = read_finding_for_person(finding_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let telemetry = read_telemetry_finding_for_caller(finding_id, ctx).await?;
    let impact = plan_scrub_for_finding(&telemetry, ctx, true).await?;

    match impact {
        ScrubImpactPlan::Existing { name, .. } => Ok(PreparedAction {
            arguments: args.clone(),
            title: Some(build_scrub_title(Some(&named))),
            description: Vec::new(),
            effects: Some(ActionEffects {
                changes: vec![Sentence::of(
                    scrub_words::ALREADY_HIDDEN,
                    vec![("rule", SentenceValue::Text(quoted(&name)))],
                )],
                stops_working: Vec::new(),
                costs: Vec::new(),
                asks_because: None,
            }),
            button_page: Some(findings_page(named.data_store_id)),
        }),
        ScrubImpactPlan::Planned { rule, readers } => {
            let (stop_lines, is_read, is_checked) =
                describe_scrub_readers(readers.as_ref(), &named.location);
            let asks_reason = if is_read || !is_checked {
                Some(Sentence::plain(if is_checked {
                    asks_because::SCRUB_IS_READ
                } else {
                    asks_because::SCRUB_NOT_CHECKED
                }))
            } else {
                None
            };
            let place_values = vec![
                ("rule", SentenceValue::Text(quoted(&rule.name))),
                ("dataType", SentenceValue::Text(quoted(&named.data_type))),
                ("location", SentenceValue::Text(quoted(&named.location))),
                ("store", SentenceValue::Text(quoted(&named.store))),
            ];
            let change_first = Sentence::of(
                if rule.hashes_for_security_events {
                    changes::SCRUB_HASHES
                } else {
                    changes::SCRUB_RULE
                },
                place_values,
            );
            Ok(PreparedAction {
                arguments: args.clone(),
                title: Some(build_scrub_title(Some(&named))),
                description: Vec::new(),
                effects: Some(ActionEffects {
                    changes: vec![change_first, Sentence::plain(changes::SCRUB_NOT_PROVEN)],
                    stops_working: stop_lines,
                    costs: Vec::new(),
                    asks_because: asks_reason,
                }),
                button_page: Some(findings_page(named.data_store_id)),
            })
        }
        ScrubImpactPlan::Unavailable(_) => Ok(PreparedAction::unchanged(args.clone())),
    }
}

/// `ScrubDataSecurityFindingTool.checkBeforeApproval`.
pub async fn check_scrub_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let Some(finding_id) = arg_uuid(args, "dataStoreFindingId") else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: dataStoreFindingId must be a finding's ID. Read the store's findings with query_data_stores first.",
        )));
    };
    let telemetry = match read_telemetry_finding_for_caller(finding_id, ctx).await {
        Ok(t) => t,
        Err(error) => {
            return Ok(Some(ActionRefusal::told(format!(
                "Nothing proposed: {error}"
            ))));
        }
    };
    match plan_scrub_for_finding(&telemetry, ctx, false).await? {
        ScrubImpactPlan::Unavailable(reason) => Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: {reason} Tell the person, in a sentence."
        )))),
        ScrubImpactPlan::Existing { .. } | ScrubImpactPlan::Planned { .. } => Ok(None),
    }
}

/// Executes `scrub_data_security_finding` (`DataSecurityButtons.scrubFinding`).
pub async fn execute_scrub_finding(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let Some(finding_id) = arg_uuid(args, "dataStoreFindingId") else {
        return Err(DbError::BadData(
            "The dataStoreFindingId given is not a finding's ID. Read the store's findings with query_data_stores first."
                .to_string(),
        ));
    };

    let named = read_finding_for_person(finding_id, ctx).await?;
    let telemetry = read_telemetry_finding_for_caller(finding_id, ctx).await?;
    let impact = plan_scrub_for_finding(&telemetry, ctx, false).await?;

    let (signal_str, rule_id, rule_name, is_proven, hides_finding) = match impact {
        ScrubImpactPlan::Unavailable(reason) => {
            return Err(DbError::BadData(reason));
        }
        ScrubImpactPlan::Existing {
            id,
            name,
            signal,
            is_proven,
        } => (signal.as_str(), id, name, is_proven, true),
        ScrubImpactPlan::Planned { rule, .. } => {
            let created_id = create_scrub_rule(ctx, &rule).await?;
            (
                rule.signal.as_str(),
                created_id.to_string(),
                rule.name,
                false,
                rule.hides_finding,
            )
        }
    };

    // Mark finding scrubbed (`DataStoreFindingService.updateColumnsByIdWithoutHooks`) and queue evaluation.
    sqlx::query(
        r#"UPDATE "DataStoreFinding" SET "isScrubbed" = $1, "updatedAt" = NOW()
           WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(hides_finding)
    .bind(telemetry.id)
    .bind(ctx.project_id)
    .execute(ctx.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    queue_evaluation(ctx.pool, ctx.project_id).await;

    let place_desc = match &named {
        Some(n) => format!("{} at {} in {}", n.data_type, n.location, n.store),
        None => "the finding's data".to_string(),
    };
    let proven_suffix = if is_proven {
        ", tested on the records it was found in"
    } else {
        ""
    };
    let target = named
        .as_ref()
        .and_then(|n| n.data_store_id)
        .map(CitationTarget::data_store);

    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "Scrubbed: the {signal_str} scrub rule \"{rule_name}\" ({rule_id}) hides {place_desc} as new data arrives{proven_suffix}. The finding is marked scrubbed, and the project is checked again. What is stored already stays until its retention ends."
        ),
        citation_target: target,
    })
}

async fn create_scrub_rule(
    ctx: &ActionContext<'_>,
    rule: &PlannedScrubRule,
) -> Result<Uuid, DbError> {
    match rule.signal {
        ScrubRuleSignal::Log | ScrubRuleSignal::Trace => {
            let table_name = if rule.signal == ScrubRuleSignal::Log {
                "LogScrubRule"
            } else {
                "TraceScrubRule"
            };
            let table = find_table(table_name)
                .ok_or_else(|| DbError::Database(format!("{table_name} table missing")))?;
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            data.insert("name".to_string(), json!(rule.name));
            data.insert("description".to_string(), json!(rule.description));
            data.insert("patternType".to_string(), json!(rule.pattern_type));
            data.insert("scrubAction".to_string(), json!(rule.scrub_action));
            data.insert("fieldsToScrub".to_string(), json!(rule.fields_to_scrub));
            data.insert("isEnabled".to_string(), Value::Bool(true));
            if let Some(sid) = rule.service_id {
                data.insert("serviceId".to_string(), json!(sid.to_string()));
            }
            if let Some(regex) = &rule.custom_regex {
                data.insert("customRegex".to_string(), json!(regex));
            }
            if !rule.attribute_keys.is_empty() {
                data.insert("attributeKeys".to_string(), json!(rule.attribute_keys));
            }
            let created = ctx
                .service
                .create(table, data, ctx.props, Vec::new())
                .await?;
            row_uuid(&created.record, "_id")
                .ok_or_else(|| DbError::BadData("The scrub rule was not saved.".to_string()))
        }
        ScrubRuleSignal::Metric => {
            let table = find_table("MetricPipelineRule")
                .ok_or_else(|| DbError::Database("MetricPipelineRule table missing".to_string()))?;
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            data.insert("name".to_string(), json!(rule.name));
            data.insert("description".to_string(), json!(rule.description));
            data.insert("ruleType".to_string(), json!("RedactAttribute"));
            data.insert("isEnabled".to_string(), Value::Bool(true));
            if let Some(sid) = rule.service_id {
                data.insert("serviceId".to_string(), json!(sid.to_string()));
            }
            if let Some(key) = rule.attribute_keys.first() {
                data.insert("addAttributeKey".to_string(), json!(key));
            }
            data.insert(
                "addAttributeValue".to_string(),
                json!(METRIC_REDACT_REPLACEMENT),
            );
            let created = ctx
                .service
                .create(table, data, ctx.props, Vec::new())
                .await?;
            row_uuid(&created.record, "_id")
                .ok_or_else(|| DbError::BadData("The scrub rule was not saved.".to_string()))
        }
    }
}
