//! Scrub It & Scrub Impact for telemetry findings (Node's `TelemetryScrubIt.ts`,
//! `TelemetryScrubImpact.ts`, `TelemetryScrubCoverage.ts` metric/plan helpers, and
//! `DataSecurityButtons.ts` at `9d77202ce4e`).
//!
//! Shared between the HTTP routes (`POST /api/data-store-finding/:id/scrub`,
//! `POST /api/data-store-finding/:id/scrub-impact`) and Ask AI's `scrub_data_security_finding`
//! action so both enforce the exact same permissions, produce the exact same proven narrow rule,
//! persist `proof` as OneUptime, update `DataStoreFinding.isScrubbed`, and queue re-evaluation.

use super::occurrences::telemetry_store_owner_id;
use super::scrub_proof::{
    built_in_pattern_type_of_data_type, fields_to_scrub_of_target,
    pick_unproven_scrub_rule_candidate, plan_proven_scrub_rule_with_candidates,
    plan_scrub_rule_candidates, read_project_data_type_pattern, read_scrub_plan_finding_record,
    ScrubOverreach, ScrubPlanFinding, ScrubProofSummary, ScrubRuleCandidate, ScrubRuleSource,
    StoredScrubRuleProof,
};
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::content_scan::setup::scan_setup;
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::kinds::{kind, telemetry_store_key_owner, TELEMETRY_KINDS};
use crate::data_security::rum_session_places::RUM_SESSION_TAGS_PREFIX;
use crate::data_security::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use crate::data_security::telemetry_scrub_coverage::{
    does_scrub_rule_cover, find_covering_scrub_rule, is_finding_hidden_by_type_pattern,
    scrub_coverage, CoveringScrubRule, TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::{
    is_metric_name_finding, scrub_target, ScrubRuleSignal, ScrubTarget, ScrubbedField,
};
use crate::drop_filter_impact::{security_events_sources, Signal};
use crate::scrub_rule_readers::{
    find_scrub_rule_readers_with_known_keys, ScrubRuleReading, CORRELATION_ID_ATTRIBUTE_KEYS,
};
use crate::state::PlatformDomainState;
use chrono::{DateTime, Utc};
use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_database_agent::js::{is_js_uuid, js_trim, utf16_prefix};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_telemetry::pipelines::is_sensitive_attribute_key;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Prefix of names for Data Security generated scrub rules (`DATA_SECURITY_SCRUB_RULE_NAME_PREFIX`).
pub const DATA_SECURITY_SCRUB_RULE_NAME_PREFIX: &str = "Data Security: ";
/// Maximum name length on `LogScrubRule` / `TraceScrubRule` (`MAX_RULE_NAME_LENGTH`).
pub const MAX_RULE_NAME_LENGTH: usize = 100;
/// Maximum name length on `MetricPipelineRule` (`MAX_METRIC_RULE_NAME_LENGTH`).
pub const MAX_METRIC_RULE_NAME_LENGTH: usize = 100;
/// Maximum description length on scrub / metric pipeline rules (`MAX_RULE_DESCRIPTION_LENGTH`).
pub const MAX_RULE_DESCRIPTION_LENGTH: usize = 500;
/// Maximum attribute key length accepted by `MetricPipelineRule` (`MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH`).
pub const MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH: usize = 100;
/// Default replacement value for metric `RedactAttribute` rules (`METRIC_REDACT_REPLACEMENT`).
pub const METRIC_REDACT_REPLACEMENT: &str = "[REDACTED]";

/// Exact refusal when a finding is in a RUM session's own details (`SESSION_DETAILS_NOT_SCRUBBABLE`).
pub const SESSION_DETAILS_NOT_SCRUBBABLE: &str =
    "Session details come from the RUM recorder, which scrub rules do not reach. Turn off user identity capture or leave this out of identify() and the session's attributes instead.";
/// Exact refusal when a finding is in a metric's name (`METRIC_NAME_NOT_SCRUBBABLE`).
pub const METRIC_NAME_NOT_SCRUBBABLE: &str =
    "A metric's name is set by the code that creates the metric, and a pipeline rule can only rename a metric whole. Rename the metric so its name carries no data, and send what varies in it as an attribute instead.";
/// Exact refusal when the finding's owning service is deleted (`SCRUB_SERVICE_GONE`).
pub const SCRUB_SERVICE_GONE: &str =
    "The service this telemetry was sent under no longer exists, so no new telemetry of it is left to scrub.";
/// Exact refusal when all candidates were tested on ClickHouse records and failed.
pub const NO_PROVEN_RULE_MESSAGE: &str =
    "No rule OneUptime can make hides this data without hiding far more than it: each one tried was proven on the records it was seen in, and failed. Stop sending it in the code that writes it.";

/// Telemetry finding loaded after verifying caller read permission (`readTelemetryFindingForCaller`).
#[derive(Debug, Clone)]
pub struct TelemetryFindingRow {
    pub id: Uuid,
    pub data_store_id: Uuid,
    pub data_type_id: String,
    pub data_type_name: Option<String>,
    pub location: String,
    pub store_kind: String,
    pub service_id: Option<Uuid>,
    pub store_key: Option<String>,
    pub is_found_by_context: Option<bool>,
    pub is_found_by_model: Option<bool>,
}

/// Scope of a scrub rule (`ScrubRuleScopeOfFinding`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubRuleScope {
    pub service_id: Option<Uuid>,
    pub service_name: String,
}

/// Origin sentence selector (`ScrubRuleOrigin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubRuleOrigin {
    ScrubIt,
    OneUptimeAi,
}

/// A planned metric pipeline rule (`RedactAttribute`).
#[derive(Debug, Clone)]
pub struct PlannedMetricScrubRule {
    pub service_id: Uuid,
    pub name: String,
    pub description: String,
    pub attribute_key: String,
    pub redact_replacement: String,
    pub filter_condition: String,
    pub filters: Vec<Value>,
}

/// A planned log or trace scrub rule with optional ClickHouse proof (`ProvenScrubItRule`).
#[derive(Debug, Clone)]
pub struct ProvenScrubItRule {
    pub signal: ScrubRuleSignal,
    pub pattern_type: String,
    pub custom_regex: Option<String>,
    pub attribute_keys: Vec<String>,
    pub scrub_action: String,
    pub fields_to_scrub: String,
    pub hashes_for_security_events: bool,
    pub data_type_id: String,
    pub data_type_name: String,
    pub scope: ScrubRuleScope,
    pub name: String,
    pub description: String,
    pub source: ScrubRuleSource,
    pub proof: Option<StoredScrubRuleProof>,
    pub overreach: Option<ScrubOverreach>,
    pub finding_id: Uuid,
}

/// Outcome of `scrub_finding` (`ScrubItOutcome` / `DataSecurityScrubResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubItOutcome {
    pub signal: String,
    pub scrub_rule_id: String,
    pub scrub_rule_name: String,
    #[serde(skip_serializing)]
    pub is_proven: bool,
    #[serde(skip_serializing)]
    pub hides_finding: bool,
}

/// Existing covering rule summary inside `DataSecurityScrubImpact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingScrubRuleSummary {
    pub id: String,
    pub name: String,
    pub signal: String,
}

/// Planned rule summary inside `DataSecurityScrubImpact` (`DataSecurityScrubRulePlan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubRulePlanSummary {
    pub signal: String,
    pub name: String,
    pub scrub_action: String,
    pub pattern_type: String,
    pub fields_to_scrub: String,
    pub data_type_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hashes_for_security_events: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<ScrubProofSummary>,
}

/// Response payload for `POST /api/data-store-finding/:id/scrub-impact` (`DataSecurityScrubImpact`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubImpactResponse {
    pub is_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_rule: Option<ExistingScrubRuleSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<ScrubRulePlanSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readers: Option<Value>,
}

/// Truncates `text` to `max_utf16` code units with trailing ellipsis (`cut`).
pub fn cut_text(text: &str, max_utf16: usize) -> String {
    if text.encode_utf16().count() <= max_utf16 {
        return text.to_string();
    }
    let prefix = utf16_prefix(text, max_utf16.saturating_sub(1));
    format!("{prefix}…")
}

/// Refuses a finding that the caller may not read, as one that is not there.
pub(super) async fn assert_caller_reads_finding(
    service: &PgService,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(finding_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));

    let readable = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await?;
    if readable.rows.is_empty() {
        return Err(DbError::BadData("Finding not found.".to_string()));
    }
    Ok(())
}

/// Reads a telemetry finding after verifying the caller may read it via `PgService`
/// (`DataSecurityButtons.readTelemetryFindingForCaller`).
pub async fn read_telemetry_finding_for_caller(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
) -> Result<TelemetryFindingRow, DbError> {
    assert_caller_reads_finding(service, project_id, finding_id, props).await?;

    let row = sqlx::query(
        r#"SELECT f."_id", f."dataStoreId", f."dataTypeId", f."dataTypeName", f."location",
                  f."isFoundByContext", f."isFoundByModel",
                  s."kind", s."serviceId", s."storeKey"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId" AND s."deletedAt" IS NULL
           WHERE f."_id" = $1 AND f."projectId" = $2 AND f."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .fetch_optional(pool)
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
    let data_store_id: Uuid = row
        .try_get("dataStoreId")
        .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(TelemetryFindingRow {
        id: finding_id,
        data_store_id,
        data_type_id,
        data_type_name: row.try_get("dataTypeName").ok().flatten(),
        location,
        store_kind,
        service_id: row.try_get("serviceId").ok().flatten(),
        store_key: row.try_get("storeKey").ok().flatten(),
        is_found_by_context: row.try_get("isFoundByContext").ok().flatten(),
        is_found_by_model: row.try_get("isFoundByModel").ok().flatten(),
    })
}

/// Resolves the service ID owning a telemetry finding (`readFindingServiceId`).
///
/// Uses [`telemetry_store_key_owner`] (`telemetry:<owner_id>:<kind>`) as fallback when
/// `serviceId` is null, and returns `None` for `Session Replays` (owned by a RUM application).
pub fn read_finding_service_id(
    store_kind: &str,
    service_id: Option<Uuid>,
    store_key: Option<&str>,
) -> Option<Uuid> {
    if store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        return None;
    }
    if let Some(id) = service_id {
        return Some(id);
    }
    telemetry_store_key_owner(store_key?)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// Validates and maps a telemetry finding to its [`ScrubTarget`] (`readScrubbableTarget`).
pub fn read_scrubbable_target(
    store_kind: &str,
    data_type_id: &str,
    location: &str,
) -> Result<(String, String, ScrubTarget), DbError> {
    if !TELEMETRY_KINDS.contains(&store_kind) {
        return Err(DbError::BadData(format!(
            "Scrub rules hide telemetry as it arrives; a finding in a {store_kind} store is not telemetry."
        )));
    }
    let location = js_trim(location).to_string();
    let data_type_id = js_trim(data_type_id).to_string();
    if location.is_empty() || data_type_id.is_empty() {
        return Err(DbError::BadData(
            "The finding has no data type or location.".to_string(),
        ));
    }
    if store_kind == kind::TELEMETRY_SESSION_REPLAYS
        && location.starts_with("sessions.")
        && !location.starts_with(RUM_SESSION_TAGS_PREFIX)
    {
        return Err(DbError::BadData(SESSION_DETAILS_NOT_SCRUBBABLE.to_string()));
    }
    if is_metric_name_finding(Some(store_kind), Some(&location)) {
        return Err(DbError::BadData(METRIC_NAME_NOT_SCRUBBABLE.to_string()));
    }
    let Some(target) = scrub_target(Some(store_kind), &location) else {
        return Err(DbError::BadData(format!(
            "No scrub rule reaches {location} of {store_kind}."
        )));
    };
    Ok((location, data_type_id, target))
}

/// Resolves the scope (`serviceId`, `serviceName`) of a log/trace scrub rule
/// (`readScrubScopeOfFinding`).
pub async fn read_scrub_scope_of_finding(
    pool: &PgPool,
    project_id: Uuid,
    store_kind: &str,
    service_id: Option<Uuid>,
    store_key: Option<&str>,
) -> Result<ScrubRuleScope, DbError> {
    if store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        return Ok(ScrubRuleScope::default());
    }
    let Some(sid) = read_finding_service_id(store_kind, service_id, store_key) else {
        return Err(DbError::BadData(SCRUB_SERVICE_GONE.to_string()));
    };
    let name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(sid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(name_opt) = name else {
        return Err(DbError::BadData(SCRUB_SERVICE_GONE.to_string()));
    };
    let trimmed = js_trim(name_opt.as_deref().unwrap_or_default());
    let service_name = if trimmed.is_empty() {
        "Service".to_string()
    } else {
        trimmed.to_string()
    };
    Ok(ScrubRuleScope {
        service_id: Some(sid),
        service_name,
    })
}

/// Built-in metric `Matches Pattern Type` mapping (`METRIC_PATTERN_TYPE_OF_DATA_TYPE`).
fn metric_pattern_type_of_data_type(data_type_id: &str) -> Option<&'static str> {
    Some(match data_type_id {
        "ip-address" => "ipAddress",
        "email-address" => "email",
        "credit-card-number" => "creditCard",
        "phone-number" => "phoneNumber",
        "us-ssn" => "ssn",
        "postal-code" => "postalCode",
        "geolocation" => "coordinates",
        _ => return None,
    })
}

/// Builds the filters for a metric `RedactAttribute` rule (`buildMetricScrubFilters`).
pub fn build_metric_scrub_filters(
    data_type_id: &str,
    attribute_key: &str,
    is_found_by_context: Option<bool>,
    is_found_by_model: Option<bool>,
) -> Vec<Value> {
    if let Some(pattern_type) = metric_pattern_type_of_data_type(data_type_id) {
        return vec![json!({
            "checkOn": "Attribute",
            "attributeKey": attribute_key,
            "conditionType": "Matches Pattern Type",
            "value": pattern_type,
        })];
    }
    if is_custom_data_type_id(data_type_id) {
        return Vec::new();
    }
    let Some(pattern) = build_scrub_pattern_for_data_type(data_type_id) else {
        return Vec::new();
    };
    let reference = TelemetryFindingReference {
        kind: kind::TELEMETRY_METRICS,
        data_type_id,
        location: "",
        service_id: None,
        is_found_by_context,
        is_found_by_model,
    };
    if !is_finding_hidden_by_type_pattern(&reference) {
        return Vec::new();
    }
    vec![json!({
        "checkOn": "Attribute",
        "attributeKey": attribute_key,
        "conditionType": "Matches Regex",
        "value": pattern,
    })]
}

/// Builds a metric `RedactAttribute` rule for a finding (`buildMetricScrubRule`).
pub fn build_metric_scrub_rule(
    finding: &TelemetryFindingRow,
    target: &ScrubTarget,
    data_type_name: &str,
) -> Result<PlannedMetricScrubRule, DbError> {
    let key = target.key.as_deref().unwrap_or_default();
    if key.encode_utf16().count() > MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH {
        return Err(DbError::BadData(format!(
            "A metric pipeline rule names an attribute in at most {MAX_METRIC_RULE_ATTRIBUTE_KEY_LENGTH} characters, and {} is longer. Rename the attribute, or stop sending it.",
            finding.location
        )));
    }
    let Some(service_id) = read_finding_service_id(
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    ) else {
        return Err(DbError::BadData(
            "The service these metrics were sent under no longer exists, so no new metrics of it are left to scrub."
                .to_string(),
        ));
    };
    let filters = build_metric_scrub_filters(
        &finding.data_type_id,
        key,
        finding.is_found_by_context,
        finding.is_found_by_model,
    );
    let name = cut_text(
        &format!(
            "{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {}",
            finding.location
        ),
        MAX_METRIC_RULE_NAME_LENGTH,
    );
    let which = if !filters.is_empty() {
        format!(
            "every value of {key} that holds {}",
            data_type_name.to_lowercase()
        )
    } else {
        format!("every value of {key}")
    };
    let description = cut_text(
        &format!(
            "Made by Data Security (\"Scrub it\") from a finding of {data_type_name} in {} ({}). It replaces {which} with {METRIC_REDACT_REPLACEMENT} in this service's metrics from now on. What is stored already stays until its retention ends.",
            finding.location, finding.store_kind
        ),
        MAX_RULE_DESCRIPTION_LENGTH,
    );
    Ok(PlannedMetricScrubRule {
        service_id,
        name,
        description,
        attribute_key: key.to_string(),
        redact_replacement: METRIC_REDACT_REPLACEMENT.to_string(),
        filter_condition: "All".to_string(),
        filters,
    })
}

fn no_rule_reason(data_type_id: &str, location: &str) -> String {
    let key_advice = format!(
        "Rename the attribute to a key a sensitive-keys rule hides (password, token, secret, ...), or stop sending {location}."
    );
    if is_custom_data_type_id(data_type_id) {
        return format!(
            "Scrub It makes rules for OneUptime's own data types. Add a custom scrub rule with your data type's pattern instead. {key_advice}"
        );
    }
    let Some(info) = built_in_data_type(data_type_id) else {
        return format!(r#""{data_type_id}" is not a data type Data Security knows."#);
    };
    if info.is_found_by_name {
        return format!(
            "{} is found by field names, not by the shape of its values, so no scrub pattern can find it. {key_advice}",
            info.name
        );
    }
    if info.category == "Business confidential" {
        return format!(
            "A marking says a document is confidential; hiding the word would not hide the document. Stop sending the document in {location}."
        );
    }
    format!(
        "{} is told apart from other values only by the words around it, which a scrub rule cannot read, so a rule would hide far more than {}. {key_advice}",
        info.name, info.name
    )
}

fn plan_legacy_fallback_candidate(
    data_type_id: &str,
    location: &str,
    target: &ScrubTarget,
) -> Result<ScrubRuleCandidate, DbError> {
    let signal = target.signal;
    let fields_to_scrub = fields_to_scrub_of_target(target);
    if let Some(built_in) = built_in_pattern_type_of_data_type(data_type_id) {
        let scrub_action = match built_in {
            "email" | "creditCard" | "ssn" | "phoneNumber" | "postalCode" | "coordinates" => "mask",
            _ => "redact",
        };
        return Ok(ScrubRuleCandidate {
            source: ScrubRuleSource::TypePattern,
            signal,
            pattern_type: built_in.to_string(),
            custom_regex: None,
            attribute_keys: Vec::new(),
            scrub_action: scrub_action.to_string(),
            fields_to_scrub: fields_to_scrub.to_string(),
            hashes_for_security_events: false,
        });
    }
    if let Some(key) = target.key.as_deref().filter(|k| {
        matches!(
            target.field,
            ScrubbedField::Attributes | ScrubbedField::Events
        ) && is_sensitive_attribute_key(utf16_prefix(k, 1_024))
            && !(target.field == ScrubbedField::Attributes
                && CORRELATION_ID_ATTRIBUTE_KEYS.contains(k))
    }) {
        let _ = key;
        return Ok(ScrubRuleCandidate {
            source: ScrubRuleSource::SensitiveKeys,
            signal,
            pattern_type: "sensitiveKeys".to_string(),
            custom_regex: None,
            attribute_keys: Vec::new(),
            scrub_action: "redact".to_string(),
            fields_to_scrub: if signal == ScrubRuleSignal::Log {
                "attributes".to_string()
            } else {
                "all".to_string()
            },
            hashes_for_security_events: false,
        });
    }
    if !is_custom_data_type_id(data_type_id) {
        if let Some(pattern) = build_scrub_pattern_for_data_type(data_type_id) {
            return Ok(ScrubRuleCandidate {
                source: ScrubRuleSource::TypePattern,
                signal,
                pattern_type: "custom".to_string(),
                custom_regex: Some(pattern),
                attribute_keys: Vec::new(),
                scrub_action: "redact".to_string(),
                fields_to_scrub: fields_to_scrub.to_string(),
                hashes_for_security_events: false,
            });
        }
    }
    Err(DbError::BadData(no_rule_reason(data_type_id, location)))
}

fn action_verb(scrub_action: &str) -> &'static str {
    match scrub_action {
        "mask" => "masks",
        "hash" => "hashes",
        _ => "redacts",
    }
}

fn fields_noun(fields_to_scrub: &str, signal: ScrubRuleSignal) -> &'static str {
    if signal == ScrubRuleSignal::Log {
        match fields_to_scrub {
            "body" => "log bodies",
            "attributes" => "log attributes",
            _ => "logs",
        }
    } else {
        match fields_to_scrub {
            "attributes" => "span attributes",
            "events" => "span events",
            "name" => "span names",
            _ => "spans",
        }
    }
}

fn describe_fields(fields_to_scrub: &str, signal: ScrubRuleSignal) -> &'static str {
    match fields_to_scrub {
        "body" => "log bodies",
        "both" => "log bodies and attribute values",
        "events" => "span events and exceptions",
        "name" => "span names",
        "all" => "span names, attributes, events and exceptions",
        _ => {
            if signal == ScrubRuleSignal::Log {
                "log attribute values"
            } else {
                "span attribute values"
            }
        }
    }
}

fn describe_scope(scope: &ScrubRuleScope, signal: ScrubRuleSignal) -> String {
    let records = if signal == ScrubRuleSignal::Log {
        "logs"
    } else {
        "spans"
    };
    if scope.service_id.is_some() {
        format!(
            "the {records} of {} only: other services' {records} are not changed",
            scope.service_name
        )
    } else {
        format!("the {records} of every service and app in the project")
    }
}

/// Builds the rule name (`nameScrubItRule`).
pub fn name_scrub_it_rule(
    candidate: &ScrubRuleCandidate,
    data_type_name: &str,
    scope: &ScrubRuleScope,
) -> String {
    let owner = if scope.service_id.is_some() {
        format!(" of {}", scope.service_name)
    } else {
        String::new()
    };
    if !candidate.attribute_keys.is_empty() {
        return cut_text(
            &format!(
                "{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {}{owner}",
                candidate.attribute_keys.join(", ")
            ),
            MAX_RULE_NAME_LENGTH,
        );
    }
    cut_text(
        &format!(
            "{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{data_type_name} in {}{owner}",
            fields_noun(&candidate.fields_to_scrub, candidate.signal)
        ),
        MAX_RULE_NAME_LENGTH,
    )
}

/// Builds the rule description (`describeRule`).
pub fn describe_scrub_it_rule(
    candidate: &ScrubRuleCandidate,
    data_type_name: &str,
    location: &str,
    store_kind: &str,
    scope: &ScrubRuleScope,
    origin: ScrubRuleOrigin,
) -> String {
    let origin_line = match origin {
        ScrubRuleOrigin::OneUptimeAi => format!(
            "Made by OneUptime AI (Data Security) from a finding of {data_type_name} in {location} ({store_kind})."
        ),
        ScrubRuleOrigin::ScrubIt => format!(
            "Made by Data Security (\"Scrub it\") from a finding of {data_type_name} in {location} ({store_kind})."
        ),
    };
    let applies = format!("It applies to {}.", describe_scope(scope, candidate.signal));
    let verb = action_verb(&candidate.scrub_action);

    if candidate.pattern_type == "namedKeys" {
        return cut_text(
            &format!(
                "{origin_line} It {verb} the whole value of {}, whatever it holds, from now on. {applies} What is stored already stays until its retention ends.",
                candidate.attribute_keys.join(", ")
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        );
    }
    if !candidate.attribute_keys.is_empty() {
        return cut_text(
            &format!(
                "{origin_line} It {verb} every {} in the values of {} from now on, and nothing in any other attribute. {applies} What is stored already stays until its retention ends.",
                data_type_name.to_lowercase(),
                candidate.attribute_keys.join(", ")
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        );
    }
    if candidate.pattern_type == "sensitiveKeys" {
        return cut_text(
            &format!(
                "{origin_line} It {verb} the whole value of every attribute whose key looks sensitive - password, token, secret, cookie, ... - and every value under such a key inside a list, a map, a log body or a JSON text, from now on. {applies} What is stored already stays until its retention ends."
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        );
    }
    if candidate.hashes_for_security_events {
        return cut_text(
            &format!(
                "{origin_line} It hashes every {} in {} from now on, rather than redacting it: people see a token instead of the address, and Security Events, which reads these {}, still sees the address behind it, so it can say which one to block. {applies} What is stored already stays until its retention ends.",
                data_type_name.to_lowercase(),
                describe_fields(&candidate.fields_to_scrub, candidate.signal),
                if candidate.signal == ScrubRuleSignal::Log {
                    "logs"
                } else {
                    "spans"
                }
            ),
            MAX_RULE_DESCRIPTION_LENGTH,
        );
    }
    cut_text(
        &format!(
            "{origin_line} It {verb} every {} in {} from now on. {applies} What is stored already stays until its retention ends.",
            data_type_name.to_lowercase(),
            describe_fields(&candidate.fields_to_scrub, candidate.signal)
        ),
        MAX_RULE_DESCRIPTION_LENGTH,
    )
}

async fn resolve_data_type_name(
    pool: &PgPool,
    project_id: Uuid,
    data_type_id: &str,
    fallback: Option<&str>,
) -> String {
    if !is_custom_data_type_id(data_type_id) {
        return built_in_data_type(data_type_id)
            .map(|dt| dt.name.to_string())
            .unwrap_or_else(|| fallback.unwrap_or(data_type_id).to_string());
    }
    let namer = read_data_types(pool, project_id)
        .await
        .map(|(n, _)| n)
        .unwrap_or_default();
    namer.name_of(data_type_id, fallback)
}

/// Plans (and proves on ClickHouse records when available) a log/trace scrub rule for a finding
/// (`planProvenScrubItRule`).
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_it_rule(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &TelemetryFindingRow,
    target: &ScrubTarget,
    origin: ScrubRuleOrigin,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<ProvenScrubItRule, DbError> {
    plan_proven_scrub_it_rule_with_candidates(
        pool,
        clickhouse,
        project_id,
        finding,
        target,
        None,
        origin,
        encryption_secret,
        now,
    )
    .await
}

/// Plans (and proves on ClickHouse records when available) a log/trace scrub rule for a finding,
/// optionally restricting candidates to `only_candidates` (for OneUptime AI written rules).
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_it_rule_with_candidates(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &TelemetryFindingRow,
    target: &ScrubTarget,
    only_candidates: Option<Vec<ScrubRuleCandidate>>,
    origin: ScrubRuleOrigin,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<ProvenScrubItRule, DbError> {
    let scope = read_scrub_scope_of_finding(
        pool,
        project_id,
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    )
    .await?;
    let owner_id = scope
        .service_id
        .map(|id| id.to_string().to_lowercase())
        .or_else(|| {
            telemetry_store_owner_id(
                Some(&finding.store_kind),
                finding.service_id,
                finding.store_key.as_deref(),
            )
        });

    let record = if owner_id.is_some() {
        read_scrub_plan_finding_record(
            pool,
            project_id,
            finding.id,
            &finding.store_kind,
            target.clone(),
        )
        .await
    } else {
        None
    };

    let mut chosen_candidate: Option<ScrubRuleCandidate> = None;
    let mut proof: Option<StoredScrubRuleProof> = None;
    let mut overreach: Option<ScrubOverreach> = None;
    let explicit_only = only_candidates.is_some();

    if let (Some(rec), Some(owner)) = (record.as_ref(), owner_id.as_deref()) {
        if clickhouse.is_some() {
            let setup = scan_setup(pool, project_id, "", now)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            let svc_str = scope
                .service_id
                .map(|id| id.to_string().to_lowercase())
                .unwrap_or_default();
            let planned = plan_proven_scrub_rule_with_candidates(
                pool,
                clickhouse,
                project_id,
                rec,
                &svc_str,
                Some(&owner.to_lowercase()),
                only_candidates,
                &setup,
                encryption_secret,
                now,
            )
            .await;
            if let Some(chosen) = planned.chosen {
                if !explicit_only || planned.is_proven {
                    chosen_candidate = Some(chosen.candidate);
                    if planned.is_proven {
                        proof = Some(chosen.outcome.proof);
                        overreach = Some(chosen.overreach);
                    }
                } else {
                    return Err(DbError::BadData(NO_PROVEN_RULE_MESSAGE.to_string()));
                }
            } else if !planned.tried.is_empty() || explicit_only {
                return Err(DbError::BadData(NO_PROVEN_RULE_MESSAGE.to_string()));
            }
        } else if explicit_only {
            return Err(DbError::BadData(NO_PROVEN_RULE_MESSAGE.to_string()));
        }
    } else if explicit_only {
        return Err(DbError::BadData(NO_PROVEN_RULE_MESSAGE.to_string()));
    }

    let candidate = match chosen_candidate {
        Some(c) => c,
        None => {
            let se_signal = match target.signal {
                ScrubRuleSignal::Log => Signal::Log,
                _ => Signal::Trace,
            };
            let se_sources = if finding.data_type_id == "ip-address" {
                security_events_sources(pool, project_id, se_signal)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let project_type = match record.as_ref().and_then(|r| r.project_type.clone()) {
                Some(pt) => Some(pt),
                None => {
                    read_project_data_type_pattern(pool, project_id, &finding.data_type_id).await
                }
            };
            let plan_finding = ScrubPlanFinding {
                data_type_id: &finding.data_type_id,
                data_category: record.as_ref().and_then(|r| r.data_category.as_deref()),
                location: &finding.location,
                target,
                project_type: project_type.as_ref(),
            };
            let svc_str = scope.service_id.map(|id| id.to_string().to_lowercase());
            let candidates =
                plan_scrub_rule_candidates(&plan_finding, &se_sources, svc_str.as_deref());
            let reference = TelemetryFindingReference {
                kind: &finding.store_kind,
                data_type_id: &finding.data_type_id,
                location: &finding.location,
                service_id: svc_str.as_deref(),
                is_found_by_context: finding.is_found_by_context,
                is_found_by_model: finding.is_found_by_model,
            };
            let covering: Vec<ScrubRuleCandidate> = candidates
                .iter()
                .filter(|c| {
                    does_scrub_rule_cover(&candidate_as_covering(c, svc_str.clone()), &reference)
                })
                .cloned()
                .collect();
            match pick_unproven_scrub_rule_candidate(&covering, &plan_finding)
                .or_else(|| pick_unproven_scrub_rule_candidate(&candidates, &plan_finding))
            {
                Some(c) => c,
                None => plan_legacy_fallback_candidate(
                    &finding.data_type_id,
                    &finding.location,
                    target,
                )?,
            }
        }
    };

    let data_type_name = resolve_data_type_name(
        pool,
        project_id,
        &finding.data_type_id,
        finding.data_type_name.as_deref(),
    )
    .await;
    let name = name_scrub_it_rule(&candidate, &data_type_name, &scope);
    let description = describe_scrub_it_rule(
        &candidate,
        &data_type_name,
        &finding.location,
        &finding.store_kind,
        &scope,
        origin,
    );

    Ok(ProvenScrubItRule {
        signal: candidate.signal,
        pattern_type: candidate.pattern_type,
        custom_regex: candidate.custom_regex,
        attribute_keys: candidate.attribute_keys,
        scrub_action: candidate.scrub_action,
        fields_to_scrub: candidate.fields_to_scrub,
        hashes_for_security_events: candidate.hashes_for_security_events,
        data_type_id: finding.data_type_id.clone(),
        data_type_name,
        scope,
        name,
        description,
        source: candidate.source,
        proof,
        overreach,
        finding_id: finding.id,
    })
}

fn candidate_as_covering(
    candidate: &ScrubRuleCandidate,
    service_id: Option<String>,
) -> CoveringScrubRule {
    CoveringScrubRule {
        id: String::new(),
        name: String::new(),
        signal: candidate.signal,
        pattern_type: candidate.pattern_type.clone(),
        custom_regex: candidate.custom_regex.clone(),
        fields_to_scrub: candidate.fields_to_scrub.clone(),
        attribute_key: None,
        service_id,
        filters: Vec::new(),
        attribute_keys: candidate.attribute_keys.clone(),
        proven_places: Vec::new(),
    }
}

fn planned_as_covering(planned: &ProvenScrubItRule) -> CoveringScrubRule {
    CoveringScrubRule {
        id: String::new(),
        name: String::new(),
        signal: planned.signal,
        pattern_type: planned.pattern_type.clone(),
        custom_regex: planned.custom_regex.clone(),
        fields_to_scrub: planned.fields_to_scrub.clone(),
        attribute_key: None,
        service_id: planned
            .scope
            .service_id
            .map(|id| id.to_string().to_lowercase()),
        filters: Vec::new(),
        attribute_keys: planned.attribute_keys.clone(),
        proven_places: Vec::new(),
    }
}

/// Saves a proven log/trace scrub rule using the caller's own permissions, then stores `proof`
/// as OneUptime (`saveProvenScrubItRule`).
pub async fn save_proven_scrub_it_rule(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    planned: &ProvenScrubItRule,
) -> Result<(String, String), DbError> {
    let table_name = if planned.signal == ScrubRuleSignal::Log {
        "LogScrubRule"
    } else {
        "TraceScrubRule"
    };
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table missing")))?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("name".to_string(), json!(planned.name));
    data.insert("description".to_string(), json!(planned.description));
    data.insert("patternType".to_string(), json!(planned.pattern_type));
    data.insert("scrubAction".to_string(), json!(planned.scrub_action));
    data.insert("fieldsToScrub".to_string(), json!(planned.fields_to_scrub));
    data.insert("isEnabled".to_string(), Value::Bool(true));
    if let Some(sid) = planned.scope.service_id {
        data.insert("serviceId".to_string(), json!(sid.to_string()));
    }
    if let Some(regex) = &planned.custom_regex {
        data.insert("customRegex".to_string(), json!(regex));
    }
    if !planned.attribute_keys.is_empty() {
        data.insert("attributeKeys".to_string(), json!(planned.attribute_keys));
    }

    let created = service.create(table, data, props, Vec::new()).await?;
    let rule_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| DbError::BadData("The scrub rule was not saved.".to_string()))?;
    let rule_name = created
        .record
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&planned.name)
        .to_string();

    // Persist `proof` as root because the column refuses person writes.
    if let Some(proof) = &planned.proof {
        let proof_json = serde_json::to_value(proof)
            .map_err(|e| DbError::Database(format!("Failed to serialize scrub rule proof: {e}")))?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table_name}" SET "proof" = $1, "updatedAt" = NOW() WHERE "_id" = $2 AND "projectId" = $3"#
        )))
        .bind(proof_json)
        .bind(rule_id)
        .bind(project_id)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    }

    Ok((rule_id.to_string(), rule_name))
}

pub async fn save_metric_scrub_rule(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    rule: &PlannedMetricScrubRule,
) -> Result<(String, String), DbError> {
    let table = find_table("MetricPipelineRule")
        .ok_or_else(|| DbError::Database("MetricPipelineRule table missing".to_string()))?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("serviceId".to_string(), json!(rule.service_id.to_string()));
    data.insert("name".to_string(), json!(rule.name));
    data.insert("description".to_string(), json!(rule.description));
    data.insert("ruleType".to_string(), json!("RedactAttribute"));
    data.insert("addAttributeKey".to_string(), json!(rule.attribute_key));
    data.insert(
        "redactReplacement".to_string(),
        json!(rule.redact_replacement),
    );
    data.insert("filterCondition".to_string(), json!(rule.filter_condition));
    data.insert("filters".to_string(), Value::Array(rule.filters.clone()));
    data.insert("isEnabled".to_string(), Value::Bool(true));

    let created = service.create(table, data, props, Vec::new()).await?;
    let rule_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .filter(|s| is_js_uuid(s))
        .ok_or_else(|| DbError::BadData("The scrub rule was not saved.".to_string()))?
        .to_string();
    let rule_name = created
        .record
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rule.name)
        .to_string();
    Ok((rule_id, rule_name))
}

/// Computes `POST /api/data-store-finding/:id/scrub-impact` (`DataSecurityButtons.getScrubImpact`).
#[allow(clippy::too_many_arguments)]
pub async fn get_scrub_impact(
    state: &PlatformDomainState,
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<ScrubImpactResponse, DbError> {
    let finding =
        read_telemetry_finding_for_caller(pool, service, project_id, finding_id, props).await?;

    let (location, data_type_id, target) = match read_scrubbable_target(
        &finding.store_kind,
        &finding.data_type_id,
        &finding.location,
    ) {
        Ok(ok) => ok,
        Err(DbError::BadData(reason)) => {
            return Ok(ScrubImpactResponse {
                is_available: false,
                unavailable_reason: Some(reason),
                existing_rule: None,
                rule: None,
                readers: None,
            });
        }
        Err(other) => return Err(other),
    };

    let effective_svc = read_finding_service_id(
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    )
    .map(|id| id.to_string().to_lowercase());
    let reference = TelemetryFindingReference {
        kind: &finding.store_kind,
        data_type_id: &data_type_id,
        location: &location,
        service_id: effective_svc.as_deref(),
        is_found_by_context: finding.is_found_by_context,
        is_found_by_model: finding.is_found_by_model,
    };

    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    if let Some(existing) = find_covering_scrub_rule(&coverage, &reference) {
        return Ok(ScrubImpactResponse {
            is_available: true,
            unavailable_reason: None,
            existing_rule: Some(ExistingScrubRuleSummary {
                id: existing.id.clone(),
                name: existing.name.clone(),
                signal: existing.signal.as_str().to_string(),
            }),
            rule: None,
            readers: None,
        });
    }

    if target.signal == ScrubRuleSignal::Metric {
        let data_type_name = resolve_data_type_name(
            pool,
            project_id,
            &data_type_id,
            finding.data_type_name.as_deref(),
        )
        .await;
        return match build_metric_scrub_rule(&finding, &target, &data_type_name) {
            Ok(rule) => Ok(ScrubImpactResponse {
                is_available: true,
                unavailable_reason: None,
                existing_rule: None,
                rule: Some(ScrubRulePlanSummary {
                    signal: "metric".to_string(),
                    name: rule.name,
                    scrub_action: "redact".to_string(),
                    pattern_type: String::new(),
                    fields_to_scrub: String::new(),
                    data_type_name: finding.data_type_name.unwrap_or_default(),
                    service_id: Some(rule.service_id.to_string()),
                    service_name: None,
                    hashes_for_security_events: None,
                    attribute_keys: None,
                    proof: None,
                }),
                readers: None,
            }),
            Err(DbError::BadData(reason)) => Ok(ScrubImpactResponse {
                is_available: false,
                unavailable_reason: Some(reason),
                existing_rule: None,
                rule: None,
                readers: None,
            }),
            Err(other) => Err(other),
        };
    }

    let planned = match plan_proven_scrub_it_rule(
        pool,
        clickhouse,
        project_id,
        &finding,
        &target,
        ScrubRuleOrigin::ScrubIt,
        encryption_secret,
        now,
    )
    .await
    {
        Ok(p) => p,
        Err(DbError::BadData(reason)) => {
            return Ok(ScrubImpactResponse {
                is_available: false,
                unavailable_reason: Some(reason),
                existing_rule: None,
                rule: None,
                readers: None,
            });
        }
        Err(other) => return Err(other),
    };

    let reader_signal = if planned.signal == ScrubRuleSignal::Log {
        Signal::Log
    } else {
        Signal::Trace
    };
    let known_keys: Vec<String> = target
        .key
        .as_ref()
        .filter(|_| {
            matches!(
                target.field,
                ScrubbedField::Attributes | ScrubbedField::Events
            )
        })
        .cloned()
        .into_iter()
        .collect();
    let readers = find_scrub_rule_readers_with_known_keys(
        state,
        pool,
        props,
        &project_id.to_string(),
        ScrubRuleReading {
            signal: reader_signal,
            pattern_type: planned.pattern_type.clone(),
            custom_regex: planned.custom_regex.clone(),
            scrub_action: Some(planned.scrub_action.clone()),
            fields_to_scrub: Some(planned.fields_to_scrub.clone()),
            service_id: planned
                .scope
                .service_id
                .map(|id| id.to_string().to_lowercase()),
            data_type_id: Some(data_type_id),
            attribute_keys: planned.attribute_keys.clone(),
        },
        &known_keys,
    )
    .await;

    let plan_summary = ScrubRulePlanSummary {
        signal: planned.signal.as_str().to_string(),
        name: planned.name,
        scrub_action: planned.scrub_action,
        pattern_type: planned.pattern_type,
        fields_to_scrub: planned.fields_to_scrub,
        data_type_name: planned.data_type_name,
        service_id: planned.scope.service_id.map(|id| id.to_string()),
        service_name: planned
            .scope
            .service_id
            .map(|_| planned.scope.service_name.clone()),
        hashes_for_security_events: planned.hashes_for_security_events.then_some(true),
        attribute_keys: (!planned.attribute_keys.is_empty()).then_some(planned.attribute_keys),
        proof: planned.proof.as_ref().map(ScrubProofSummary::from),
    };

    Ok(ScrubImpactResponse {
        is_available: true,
        unavailable_reason: None,
        existing_rule: None,
        rule: Some(plan_summary),
        readers: Some(readers),
    })
}

/// Executes `POST /api/data-store-finding/:id/scrub` (`DataSecurityButtons.scrubFinding`).
#[allow(clippy::too_many_arguments)]
pub async fn scrub_finding(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<ScrubItOutcome, DbError> {
    let finding =
        read_telemetry_finding_for_caller(pool, service, project_id, finding_id, props).await?;
    let (location, data_type_id, target) = read_scrubbable_target(
        &finding.store_kind,
        &finding.data_type_id,
        &finding.location,
    )?;

    let effective_svc = read_finding_service_id(
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    )
    .map(|id| id.to_string().to_lowercase());
    let reference = TelemetryFindingReference {
        kind: &finding.store_kind,
        data_type_id: &data_type_id,
        location: &location,
        service_id: effective_svc.as_deref(),
        is_found_by_context: finding.is_found_by_context,
        is_found_by_model: finding.is_found_by_model,
    };

    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

    let outcome = if let Some(existing) = find_covering_scrub_rule(&coverage, &reference) {
        ScrubItOutcome {
            signal: existing.signal.as_str().to_string(),
            scrub_rule_id: existing.id.clone(),
            scrub_rule_name: existing.name.clone(),
            is_proven: !existing.proven_places.is_empty(),
            hides_finding: true,
        }
    } else if target.signal == ScrubRuleSignal::Metric {
        let data_type_name = resolve_data_type_name(
            pool,
            project_id,
            &data_type_id,
            finding.data_type_name.as_deref(),
        )
        .await;
        let metric_rule = build_metric_scrub_rule(&finding, &target, &data_type_name)?;
        let (rule_id, rule_name) =
            save_metric_scrub_rule(service, project_id, props, &metric_rule).await?;
        ScrubItOutcome {
            signal: "metric".to_string(),
            scrub_rule_id: rule_id,
            scrub_rule_name: rule_name,
            is_proven: false,
            hides_finding: true,
        }
    } else {
        let planned = plan_proven_scrub_it_rule(
            pool,
            clickhouse,
            project_id,
            &finding,
            &target,
            ScrubRuleOrigin::ScrubIt,
            encryption_secret,
            now,
        )
        .await?;
        let (rule_id, rule_name) =
            save_proven_scrub_it_rule(pool, service, project_id, props, &planned).await?;
        let is_proven = planned.proof.is_some();
        let hides_finding =
            is_proven || does_scrub_rule_cover(&planned_as_covering(&planned), &reference);
        ScrubItOutcome {
            signal: planned.signal.as_str().to_string(),
            scrub_rule_id: rule_id,
            scrub_rule_name: rule_name,
            is_proven,
            hides_finding,
        }
    };

    sqlx::query(
        r#"UPDATE "DataStoreFinding" SET "isScrubbed" = $1, "updatedAt" = NOW()
           WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(outcome.hides_finding)
    .bind(finding.id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    queue_evaluation(pool, project_id).await;

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_finding_service_id_parses_store_key_middle_segment() {
        let svc = Uuid::new_v4();
        let key = format!("telemetry:{svc}:Logs");
        assert_eq!(
            read_finding_service_id(kind::TELEMETRY_LOGS, None, Some(&key)),
            Some(svc)
        );
        // Session Replays belong to a RUM app, never a service.
        let rum_key = format!("telemetry:{svc}:Session Replays");
        assert_eq!(
            read_finding_service_id(kind::TELEMETRY_SESSION_REPLAYS, Some(svc), Some(&rum_key)),
            None
        );
    }

    #[test]
    fn metric_scrub_filters_use_pattern_type_for_builtins() {
        let filters = build_metric_scrub_filters("email-address", "user.email", None, None);
        assert_eq!(filters.len(), 1);
        assert_eq!(filters[0]["checkOn"], "Attribute");
        assert_eq!(filters[0]["attributeKey"], "user.email");
        assert_eq!(filters[0]["conditionType"], "Matches Pattern Type");
        assert_eq!(filters[0]["value"], "email");
    }

    #[test]
    fn metric_scrub_filters_empty_for_name_only_types() {
        let filters = build_metric_scrub_filters("person-name", "customer_name", None, None);
        assert!(filters.is_empty());
    }

    #[test]
    fn legacy_fallback_candidate_covers_builtins_sensitive_keys_custom_and_refusal() {
        let log_body = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Body,
            key: None,
        };
        let email = plan_legacy_fallback_candidate("email-address", "body", &log_body);
        assert!(email.is_ok(), "{email:?}");
        if let Ok(candidate) = email {
            assert_eq!(candidate.pattern_type, "email");
            assert_eq!(candidate.scrub_action, "mask");
            assert_eq!(candidate.fields_to_scrub, "body");
        }

        let ip = plan_legacy_fallback_candidate("ip-address", "body", &log_body);
        assert!(ip.is_ok(), "{ip:?}");
        if let Ok(candidate) = ip {
            assert_eq!(candidate.pattern_type, "ipAddress");
            assert_eq!(candidate.scrub_action, "redact");
        }

        let log_secret_attr = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Attributes,
            key: Some("password".to_string()),
        };
        let sensitive_log =
            plan_legacy_fallback_candidate("person-name", "attributes.password", &log_secret_attr);
        assert!(sensitive_log.is_ok(), "{sensitive_log:?}");
        if let Ok(candidate) = sensitive_log {
            assert_eq!(candidate.pattern_type, "sensitiveKeys");
            assert_eq!(candidate.fields_to_scrub, "attributes");
        }

        let span_secret_attr = ScrubTarget {
            signal: ScrubRuleSignal::Trace,
            field: ScrubbedField::Attributes,
            key: Some("password".to_string()),
        };
        let sensitive_span =
            plan_legacy_fallback_candidate("person-name", "attributes.password", &span_secret_attr);
        assert!(sensitive_span.is_ok(), "{sensitive_span:?}");
        if let Ok(candidate) = sensitive_span {
            assert_eq!(candidate.pattern_type, "sensitiveKeys");
            assert_eq!(candidate.fields_to_scrub, "all");
        }

        // Built-in data type without a built-in pattern type falls back to a custom regex.
        let token = plan_legacy_fallback_candidate("github-token", "body", &log_body);
        assert!(token.is_ok(), "{token:?}");
        if let Ok(candidate) = token {
            assert_eq!(candidate.pattern_type, "custom");
            assert!(candidate.custom_regex.is_some());
        }

        // Context-only type on body cannot be scrubbed without hiding non-sensitive data.
        let refused = plan_legacy_fallback_candidate("person-name", "body", &log_body);
        assert!(matches!(refused, Err(DbError::BadData(_))));
    }
}
