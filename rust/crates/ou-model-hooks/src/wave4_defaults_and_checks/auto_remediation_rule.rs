//! `AutoRemediationRuleHooks` (`AutoRemediationRuleService.ts`, `A5-T2-11`):
//! - Defaults omitted `remediationAction` to `"OneUptimeAI"` (or `"Runbooks"` when `runbooks`
//!   is non-empty without AI selection/command flags) and validates the enum.
//! - Tightens `onlyIfOpenAfterMinutes` to `0..=1440` (1 day).
//! - Validates `externalMcpServers` (<= 20) and `codeRepositories` (<= 100) caps.
//! - Enforces rule shape (`investigates || fixes`), trigger-scoped criteria, Data Security AI
//!   defaults & validation, Cloud Savings AI defaults & validation, Kubernetes-agent Runner
//!   refusal, and `RunnerAiCommandsPick.allowPickedRunners`.

use super::{extract_str, project_id_of};
use crate::runner::is_kubernetes_agent_runner_row;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const ACTION_ONEUPTIME_AI: &str = "OneUptimeAI";
const ACTION_RUNBOOKS: &str = "Runbooks";
const VALID_ACTIONS: &[&str] = &[ACTION_ONEUPTIME_AI, ACTION_RUNBOOKS];

const MAX_WAIT_MINUTES: i64 = 24 * 60;
const MAX_AI_CONTEXT_CHARS: usize = 20_000;
const MAX_EXTERNAL_MCP_SERVERS_PER_RULE: usize = 20;
const MAX_CODE_REPOSITORIES_PER_RULE: usize = 100;
const MAX_DATA_SECURITY_CONDITION_VALUES: usize = 100;
const MAX_DATA_SECURITY_VALUE_LEN: usize = 100;
const CLOUD_SAVINGS_DEFAULT_MONTHLY_LIMIT: f64 = 500.0;
const CLOUD_SAVINGS_MAX_MONTHLY_LIMIT: f64 = 10_000_000.0;
const RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN: &str = "^(?!)";

const TRIGGER_INCIDENT: &str = "Incident";
const TRIGGER_ALERT: &str = "Alert";
const TRIGGER_PROFILE: &str = "Profile";
const TRIGGER_TRACE: &str = "Trace";
const TRIGGER_EXCEPTION: &str = "Exception";
const TRIGGER_LOG: &str = "Log";
const TRIGGER_METRIC: &str = "Metric";
const TRIGGER_DATA_SECURITY: &str = "DataSecurityIssue";
const TRIGGER_CLOUD_SAVING: &str = "CloudSaving";

const VALID_TRIGGERS: &[&str] = &[
    TRIGGER_INCIDENT,
    TRIGGER_ALERT,
    TRIGGER_PROFILE,
    TRIGGER_TRACE,
    TRIGGER_EXCEPTION,
    TRIGGER_LOG,
    TRIGGER_METRIC,
    TRIGGER_DATA_SECURITY,
    TRIGGER_CLOUD_SAVING,
];

const TELEMETRY_CRITERIA_FIELDS: &[&str] = &["services", "serviceLabels", "serviceNamePattern"];

const INCIDENT_CRITERIA_FIELDS: &[&str] = &[
    "monitors",
    "incidentSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
];

const ALERT_CRITERIA_FIELDS: &[&str] = &[
    "monitors",
    "alertSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
];

const DATA_SECURITY_CRITERIA_FIELDS: &[&str] = &[
    "dataSecurityChecks",
    "dataSecurityCheckGroups",
    "dataSecuritySeverities",
    "dataStoreSensitivities",
    "dataStoreKinds",
    "dataStoreProviders",
    "dataStoreEnvironments",
    "dataStoreLabels",
    "dataCategories",
    "services",
    "serviceLabels",
    "serviceNamePattern",
];

const CLOUD_SAVING_CRITERIA_FIELDS: &[&str] = &[
    "cloudSavingActionGroups",
    "cloudSavingEnvironments",
    "cloudSavingProviders",
];

const PATTERN_FIELDS: &[&str] = &["titlePattern", "descriptionPattern", "serviceNamePattern"];

const DATA_SECURITY_WORK_SPEC: &[(&str, &str, &str, &[&str])] = &[
    (
        "dataSecurityAnalyze",
        "Data Security: Analyze",
        "WithoutAsking",
        &["Off", "WithoutAsking"],
    ),
    (
        "dataSecurityContain",
        "Data Security: Contain",
        "Suggest",
        &["Off", "Suggest", "WithoutAsking"],
    ),
    (
        "dataSecurityFix",
        "Data Security: Fix",
        "Suggest",
        &["Off", "Suggest", "WithoutAsking"],
    ),
    (
        "dataSecurityJudge",
        "Data Security: Judge",
        "Suggest",
        &["Off", "Suggest", "WithoutAsking"],
    ),
];

const DATA_SECURITY_CONDITION_LIST_FIELDS: &[&str] = &[
    "dataSecurityChecks",
    "dataSecurityCheckGroups",
    "dataSecuritySeverities",
    "dataStoreSensitivities",
    "dataStoreKinds",
    "dataStoreProviders",
    "dataStoreEnvironments",
    "dataCategories",
];

const DATA_SECURITY_CHECKS: &[&str] = &[
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
    "readable-without-credentials",
    "not-encrypted-at-rest",
    "no-customer-managed-key",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
    "many-readers",
    "unused-access",
    "secrets-stored",
    "card-security-codes-stored",
    "card-numbers-readable",
    "plaintext-passwords",
    "production-data-in-non-production",
    "stale-sensitive-data",
    "new-personal-data-column",
    "residency-violation",
    "sensitive-data-to-ai",
    "sensitive-data-in-ai-store",
];

const DATA_SECURITY_CHECK_GROUPS: &[&str] = &[
    "Exposure",
    "Encryption",
    "Recovery",
    "Visibility",
    "Access",
    "Data hygiene",
    "Telemetry",
    "Residency",
    "AI",
];

const DATA_SECURITY_SEVERITIES: &[&str] = &["Critical", "High", "Medium", "Low"];
const DATA_SENSITIVITIES: &[&str] = &["Restricted", "Confidential", "Internal", "Public"];
const DATA_STORE_ENVIRONMENTS: &[&str] = &["Production", "Staging", "Development", "Test", "Unknown"];
const DATA_CATEGORIES: &[&str] = &[
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Secrets and credentials",
    "Special category",
    "Business confidential",
];

const DATA_STORE_KINDS: &[&str] = &[
    "AWS S3 Bucket",
    "AWS RDS Instance",
    "AWS Aurora Cluster",
    "AWS RDS Snapshot",
    "AWS DynamoDB Table",
    "AWS Redshift Cluster",
    "AWS DocumentDB Cluster",
    "AWS OpenSearch Domain",
    "AWS ElastiCache Cluster",
    "AWS EFS File System",
    "Azure Storage Account",
    "Azure SQL Database",
    "Azure Cosmos DB Account",
    "Azure PostgreSQL Server",
    "Azure MySQL Server",
    "Google Cloud Storage Bucket",
    "Google Cloud SQL Instance",
    "Google BigQuery Dataset",
    "Google Firestore Database",
    "Google Spanner Instance",
    "Google Bigtable Instance",
    "PostgreSQL",
    "MySQL",
    "MongoDB",
    "SQL Server",
    "Oracle",
    "Redis",
    "Elasticsearch",
    "OpenSearch",
    "Snowflake",
    "ClickHouse",
    "Databricks",
    "Amazon Athena",
    "Microsoft Dataverse",
    "Logs",
    "Traces",
    "Exceptions",
    "Session Replays",
    "AI Conversations",
    "Metrics",
    "Security Events",
    "Network Flows",
    "Security Address Vault",
    "Security User Vault",
];

const CLOUD_SAVING_RULE_COLUMNS: &[&str] = &[
    "cloudSavingAutonomy",
    "cloudSavingMonthlyLimit",
    "cloudSavingActionGroups",
    "cloudSavingEnvironments",
    "cloudSavingProviders",
];

const CLOUD_SAVING_AUTONOMIES: &[&str] = &["Off", "Suggest", "WithoutAsking"];
const CLOUD_SAVING_ACTION_GROUPS: &[&str] =
    &["Stop", "ChangeVolumeType", "Resize", "DeleteVolume"];
const CLOUD_SAVING_ENVIRONMENTS: &[&str] = &["Production", "NonProduction", "Unknown"];
const CLOUD_SAVING_PROVIDERS: &[&str] = &["aws", "gcp", "azure"];

fn allowed_fields_for_trigger(trigger: &str) -> Option<&'static [&'static str]> {
    match trigger {
        TRIGGER_INCIDENT => Some(INCIDENT_CRITERIA_FIELDS),
        TRIGGER_ALERT => Some(ALERT_CRITERIA_FIELDS),
        TRIGGER_PROFILE | TRIGGER_TRACE | TRIGGER_EXCEPTION | TRIGGER_LOG | TRIGGER_METRIC => {
            Some(TELEMETRY_CRITERIA_FIELDS)
        }
        TRIGGER_DATA_SECURITY => Some(DATA_SECURITY_CRITERIA_FIELDS),
        TRIGGER_CLOUD_SAVING => Some(CLOUD_SAVING_CRITERIA_FIELDS),
        _ => None,
    }
}

fn trigger_rules_label(trigger: &str) -> &'static str {
    match trigger {
        TRIGGER_INCIDENT => "incident AI rules",
        TRIGGER_ALERT => "alert AI rules",
        TRIGGER_PROFILE => "profile AI rules",
        TRIGGER_TRACE => "trace AI rules",
        TRIGGER_EXCEPTION => "exception AI rules",
        TRIGGER_LOG => "log AI rules",
        TRIGGER_METRIC => "metric AI rules",
        TRIGGER_DATA_SECURITY => "Data Security AI rules",
        TRIGGER_CLOUD_SAVING => "savings AI rules",
        _ => "AI rules",
    }
}

fn criterion_title(field: &str) -> &str {
    match field {
        "monitors" => "Monitors",
        "incidentSeverities" => "Incident Severities",
        "alertSeverities" => "Alert Severities",
        "labels" => "Labels",
        "monitorLabels" => "Monitor Labels",
        "titlePattern" => "Title Pattern",
        "descriptionPattern" => "Description Pattern",
        "services" => "Services",
        "serviceLabels" => "Service Labels",
        "serviceNamePattern" => "Service Name Pattern",
        "dataSecurityChecks" => "Data Security Checks",
        "dataSecurityCheckGroups" => "Data Security Check Groups",
        "dataSecuritySeverities" => "Data Security Severities",
        "dataStoreSensitivities" => "Data Store Sensitivities",
        "dataStoreKinds" => "Data Store Kinds",
        "dataStoreProviders" => "Data Store Providers",
        "dataStoreEnvironments" => "Data Store Environments",
        "dataStoreLabels" => "Data Store Labels",
        "dataCategories" => "Data Categories",
        "cloudSavingActionGroups" => "Cloud Saving: Changes",
        "cloudSavingEnvironments" => "Cloud Saving: Environments",
        "cloudSavingProviders" => "Cloud Saving: Clouds",
        other => other,
    }
}

fn join_with_or(items: &[&str]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].to_string(),
        2 => format!("{} or {}", items[0], items[1]),
        _ => format!(
            "{} or {}",
            items[..items.len() - 1].join(", "),
            items[items.len() - 1]
        ),
    }
}

fn extract_id_from_item(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
        }
        Value::Object(map) => map
            .get("_id")
            .or_else(|| map.get("id"))
            .or_else(|| map.get("value"))
            .and_then(extract_id_from_item),
        _ => None,
    }
}

fn read_unique_ids(val: Option<&Value>) -> Vec<String> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let items: Vec<&Value> = match v {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    for item in items {
        if let Some(id) = extract_id_from_item(item) {
            if seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}

fn assert_mcp_servers_and_repos_fit(data: &PgRow) -> Result<(), DbError> {
    if let Some(servers) = data.get("externalMcpServers") {
        if read_unique_ids(Some(servers)).len() > MAX_EXTERNAL_MCP_SERVERS_PER_RULE {
            return Err(DbError::BadData(format!(
                "A rule can name at most {MAX_EXTERNAL_MCP_SERVERS_PER_RULE} MCP servers. Leave the list empty to let OneUptime AI use all of them."
            )));
        }
    }
    if let Some(repos) = data.get("codeRepositories") {
        if read_unique_ids(Some(repos)).len() > MAX_CODE_REPOSITORIES_PER_RULE {
            return Err(DbError::BadData(format!(
                "A rule can name at most {MAX_CODE_REPOSITORIES_PER_RULE} code repositories. Leave the list empty to let OneUptime AI use all of them."
            )));
        }
    }
    Ok(())
}

fn assert_wait_fits(val: Option<&Value>) -> Result<(), DbError> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let parsed: Option<i64> = match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<i64>().ok()
            }
        }
        _ => None,
    };
    let Some(mins) = parsed else {
        return Err(DbError::BadData(
            "Only If Open After (Minutes) must be a whole number of minutes. Leave it empty to investigate right away.".to_string(),
        ));
    };
    if mins < 0 {
        return Err(DbError::BadData(
            "Only If Open After (Minutes) cannot be negative. Leave it empty to investigate right away.".to_string(),
        ));
    }
    if mins > MAX_WAIT_MINUTES {
        return Err(DbError::BadData(format!(
            "Only If Open After (Minutes) can be at most {MAX_WAIT_MINUTES} minutes (a day)."
        )));
    }
    Ok(())
}

fn assert_ai_context_fits(val: Option<&Value>) -> Result<(), DbError> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Some(s) = extract_str(Some(v)) else {
        return Err(DbError::BadData("AI context must be text.".to_string()));
    };
    if s.chars().count() > MAX_AI_CONTEXT_CHARS {
        return Err(DbError::BadData(
            "AI context cannot exceed 20,000 characters.".to_string(),
        ));
    }
    Ok(())
}

fn assert_remediation_action(val: Option<&Value>, reject_empty: bool) -> Result<(), DbError> {
    let Some(v) = val else {
        return Ok(());
    };
    let is_empty = v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
    if is_empty {
        if reject_empty {
            return Err(DbError::BadData(format!(
                "Fix With must be one of: {}.",
                VALID_ACTIONS.join(", ")
            )));
        }
        return Ok(());
    }
    if !v.as_str().is_some_and(|s| VALID_ACTIONS.contains(&s)) {
        return Err(DbError::BadData(format!(
            "Fix With must be one of: {}.",
            VALID_ACTIONS.join(", ")
        )));
    }
    Ok(())
}

fn resolve_remediation_action_on_create(data: &PgRow) -> Result<String, DbError> {
    if let Some(s) = data
        .get("remediationAction")
        .and_then(Value::as_str)
        .filter(|s| VALID_ACTIONS.contains(s))
    {
        return Ok(s.to_string());
    }
    assert_remediation_action(data.get("remediationAction"), false)?;
    let has_runbooks = data
        .get("runbooks")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let ai_composes = data.get("aiComposesCommands") == Some(&Value::Bool(true));
    let ai_selects = data.get("aiSelectsRunbook") == Some(&Value::Bool(true));
    if has_runbooks && !ai_composes && !ai_selects {
        Ok(ACTION_RUNBOOKS.to_string())
    } else {
        Ok(ACTION_ONEUPTIME_AI.to_string())
    }
}

fn assert_shape_fits(investigates: Option<&Value>, fixes: Option<&Value>) -> Result<(), DbError> {
    if let Some(v) = investigates {
        if !v.is_boolean() {
            return Err(DbError::BadData(
                "Investigates must be true or false.".to_string(),
            ));
        }
    }
    if let Some(v) = fixes {
        if !v.is_boolean() {
            return Err(DbError::BadData("Fixes must be true or false.".to_string()));
        }
    }
    let does_investigate = investigates == Some(&Value::Bool(true));
    let does_fix = fixes != Some(&Value::Bool(false));
    if !does_investigate && !does_fix {
        return Err(DbError::BadData(
            "An AI rule must investigate what it matches, fix it, or both. Turn investigating or fixing on.".to_string(),
        ));
    }
    Ok(())
}

fn has_criterion_value(field: &str, val: Option<&Value>) -> bool {
    let Some(v) = val else {
        return false;
    };
    if PATTERN_FIELDS.contains(&field) {
        return v.as_str().is_some_and(|s| {
            let t = s.trim();
            !t.is_empty() && t != RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN
        });
    }
    v.as_array().is_some_and(|a| !a.is_empty())
}

fn all_known_criteria_fields() -> Vec<&'static str> {
    let mut fields = Vec::new();
    for trigger in VALID_TRIGGERS {
        if let Some(list) = allowed_fields_for_trigger(trigger) {
            for &f in list {
                if !fields.contains(&f) {
                    fields.push(f);
                }
            }
        }
    }
    fields
}

fn assert_criteria_fit_trigger(trigger: Option<&str>, data: &PgRow) -> Result<(), DbError> {
    let Some(trigger_str) = trigger.filter(|t| VALID_TRIGGERS.contains(t)) else {
        return Err(DbError::BadData(format!(
            "Trigger Entity Type must be one of {}.",
            VALID_TRIGGERS.join(", ")
        )));
    };
    let allowed = allowed_fields_for_trigger(trigger_str).unwrap_or(&[]);
    let all_fields = all_known_criteria_fields();

    let mut used: Vec<String> = Vec::new();
    if let Some(filters) = data
        .get("criteria")
        .and_then(Value::as_object)
        .and_then(|o| o.get("filters"))
        .and_then(Value::as_array)
    {
        for f in filters {
            if let Some(field) = f.as_object().and_then(|o| o.get("field")).and_then(Value::as_str)
            {
                used.push(field.to_string());
            }
        }
    }
    for &field in &all_fields {
        if has_criterion_value(field, data.get(field)) {
            used.push(field.to_string());
        }
    }

    for field in used {
        if !all_fields.contains(&field.as_str()) || allowed.contains(&field.as_str()) {
            continue;
        }
        let owners: Vec<&str> = VALID_TRIGGERS
            .iter()
            .filter(|t| {
                allowed_fields_for_trigger(t).is_some_and(|list| list.contains(&field.as_str()))
            })
            .map(|t| trigger_rules_label(t))
            .collect();
        return Err(DbError::BadData(format!(
            "{} can only be used by {}.",
            criterion_title(&field),
            join_with_or(&owners)
        )));
    }
    Ok(())
}

fn assert_no_data_security_work(trigger: Option<&str>, data: &PgRow) -> Result<(), DbError> {
    if trigger == Some(TRIGGER_DATA_SECURITY) {
        return Ok(());
    }
    for &(col, title, _, _) in DATA_SECURITY_WORK_SPEC {
        if data.get(col).is_some_and(|v| !v.is_null()) {
            return Err(DbError::BadData(format!(
                "{title} can only be used by Data Security AI rules."
            )));
        }
    }
    Ok(())
}

fn assert_data_security_rule_fits(values: &PgRow) -> Result<(), DbError> {
    let mut does_something = false;
    for &(col, title, default_val, allowed) in DATA_SECURITY_WORK_SPEC {
        let effective = match values.get(col).filter(|v| !v.is_null()) {
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err(DbError::BadData(format!(
                        "{title} must be one of {}.",
                        allowed.join(", ")
                    )));
                };
                if !allowed.contains(&s) {
                    return Err(DbError::BadData(format!(
                        "{title} must be one of {}.",
                        allowed.join(", ")
                    )));
                }
                s
            }
            None => default_val,
        };
        if effective != "Off" {
            does_something = true;
        }
    }
    if !does_something {
        return Err(DbError::BadData(
            "A Data Security AI rule must turn on at least one kind of work: analyze, contain, fix or judge.".to_string(),
        ));
    }

    for &field in DATA_SECURITY_CONDITION_LIST_FIELDS {
        let Some(v) = values.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        let title = criterion_title(field);
        let Some(arr) = v.as_array() else {
            return Err(DbError::BadData(format!("{title} must be a list.")));
        };
        if arr.len() > MAX_DATA_SECURITY_CONDITION_VALUES {
            return Err(DbError::BadData(format!(
                "{title} can hold at most {MAX_DATA_SECURITY_CONDITION_VALUES} values."
            )));
        }
        let allowed_list: Option<(&[&str], Option<&str>)> = match field {
            "dataSecurityChecks" => {
                Some((DATA_SECURITY_CHECKS, Some("the ids of Data Security's checks")))
            }
            "dataSecurityCheckGroups" => Some((DATA_SECURITY_CHECK_GROUPS, None)),
            "dataSecuritySeverities" => Some((DATA_SECURITY_SEVERITIES, None)),
            "dataStoreSensitivities" => Some((DATA_SENSITIVITIES, None)),
            "dataStoreKinds" => Some((
                DATA_STORE_KINDS,
                Some("the kinds of store Data Security finds"),
            )),
            "dataStoreProviders" => None,
            "dataStoreEnvironments" => Some((DATA_STORE_ENVIRONMENTS, None)),
            "dataCategories" => Some((DATA_CATEGORIES, None)),
            _ => None,
        };
        for item in arr {
            let Some(s) = item.as_str().filter(|s| !s.trim().is_empty()) else {
                return Err(DbError::BadData(format!(
                    "{title} must be a list of names."
                )));
            };
            if let Some((allowed_vals, holds_desc)) = allowed_list {
                if !allowed_vals.contains(&s) {
                    let expected = holds_desc
                        .map(ToString::to_string)
                        .unwrap_or_else(|| join_with_or(allowed_vals));
                    let preview: String = s.chars().take(MAX_DATA_SECURITY_VALUE_LEN).collect();
                    return Err(DbError::BadData(format!(
                        "{title} can only hold {expected}; \"{preview}\" is not one of them."
                    )));
                }
            } else if s.len() > MAX_DATA_SECURITY_VALUE_LEN {
                return Err(DbError::BadData(format!(
                    "Each of {title} can be at most {MAX_DATA_SECURITY_VALUE_LEN} characters."
                )));
            }
        }
    }
    Ok(())
}

fn prepare_new_data_security_rule(data: &mut PgRow) -> Result<(), DbError> {
    assert_data_security_rule_fits(data)?;
    for &(col, _, default_val, _) in DATA_SECURITY_WORK_SPEC {
        if data.get(col).is_none_or(Value::is_null) {
            data.insert(col.to_string(), Value::String(default_val.to_string()));
        }
    }
    Ok(())
}

fn assert_no_cloud_saving_work(trigger: Option<&str>, data: &PgRow) -> Result<(), DbError> {
    if trigger == Some(TRIGGER_CLOUD_SAVING) {
        return Ok(());
    }
    for &col in CLOUD_SAVING_RULE_COLUMNS {
        if let Some(val) = data.get(col) {
            let empty_arr = val.as_array().is_some_and(Vec::is_empty);
            if !val.is_null() && !empty_arr {
                return Err(DbError::BadData(
                    "The Cloud Saving settings can only be used by AI rules for savings."
                        .to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn cloud_saving_can_cover_non_production(values: &PgRow) -> bool {
    if let Some(criteria) = values.get("criteria").and_then(Value::as_object) {
        let filters = criteria
            .get("filters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !filters.is_empty() {
            let cond = criteria
                .get("filterCondition")
                .and_then(Value::as_str)
                .unwrap_or("All");
            if cond != "All" {
                return true;
            }
            for filter in &filters {
                let Some(obj) = filter.as_object() else {
                    continue;
                };
                if obj.get("field").and_then(Value::as_str) != Some("cloudSavingEnvironments") {
                    continue;
                }
                let envs: Vec<String> = obj
                    .get("value")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let named = envs.iter().any(|e| e == "NonProduction");
                let op = obj.get("operator").and_then(Value::as_str).unwrap_or("");
                let covers = match op {
                    "hasNoneOf" | "HasNoneOf" => !named,
                    "hasAllOf" | "HasAllOf" => named && envs.len() == 1,
                    _ => named,
                };
                if !covers {
                    return false;
                }
            }
            return true;
        }
    }
    let envs: Vec<&str> = values
        .get("cloudSavingEnvironments")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    envs.is_empty() || envs.contains(&"NonProduction")
}

fn assert_cloud_saving_rule_fits(values: &PgRow) -> Result<(), DbError> {
    if let Some(v) = values.get("cloudSavingAutonomy").filter(|v| !v.is_null()) {
        if !v.as_str().is_some_and(|s| CLOUD_SAVING_AUTONOMIES.contains(&s)) {
            return Err(DbError::BadData(format!(
                "Cloud Saving: Autonomy must be one of {}.",
                CLOUD_SAVING_AUTONOMIES.join(", ")
            )));
        }
    }
    let list_specs: [(&str, &str, &[&str]); 3] = [
        (
            "cloudSavingActionGroups",
            "Cloud Saving: Changes",
            CLOUD_SAVING_ACTION_GROUPS,
        ),
        (
            "cloudSavingEnvironments",
            "Cloud Saving: Environments",
            CLOUD_SAVING_ENVIRONMENTS,
        ),
        (
            "cloudSavingProviders",
            "Cloud Saving: Clouds",
            CLOUD_SAVING_PROVIDERS,
        ),
    ];
    for (col, title, allowed) in list_specs {
        if let Some(val) = values.get(col).filter(|v| !v.is_null()) {
            let ok = val.as_array().is_some_and(|arr| {
                arr.len() <= 20
                    && arr
                        .iter()
                        .all(|item| item.as_str().is_some_and(|s| allowed.contains(&s)))
            });
            if !ok {
                return Err(DbError::BadData(format!(
                    "{title} must be a list of: {}.",
                    allowed.join(", ")
                )));
            }
        }
    }
    if let Some(limit) = values.get("cloudSavingMonthlyLimit").filter(|v| !v.is_null()) {
        let is_empty_str = limit.as_str().is_some_and(|s| s.trim().is_empty());
        if !is_empty_str {
            let parsed = match limit {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            let ok = parsed.is_some_and(|a| {
                a.is_finite() && (0.0..=CLOUD_SAVINGS_MAX_MONTHLY_LIMIT).contains(&a)
            });
            if !ok {
                return Err(DbError::BadData(format!(
                    "Cloud Saving: Monthly Limit must be a number from 0 to {}.",
                    CLOUD_SAVINGS_MAX_MONTHLY_LIMIT as i64
                )));
            }
        }
    }
    let effective_autonomy = values
        .get("cloudSavingAutonomy")
        .and_then(Value::as_str)
        .filter(|s| CLOUD_SAVING_AUTONOMIES.contains(s))
        .unwrap_or("Suggest");
    if effective_autonomy == "WithoutAsking" && !cloud_saving_can_cover_non_production(values) {
        return Err(DbError::BadData(
            "A rule that acts without asking must cover non-production resources: OneUptime AI never changes production, or a resource whose environment is not known, without a person.".to_string(),
        ));
    }
    Ok(())
}

fn prepare_new_cloud_saving_rule(data: &mut PgRow) -> Result<(), DbError> {
    if data.get("cloudSavingAutonomy").is_none_or(Value::is_null) {
        data.insert(
            "cloudSavingAutonomy".to_string(),
            Value::String("Suggest".to_string()),
        );
    }
    let limit_empty = match data.get("cloudSavingMonthlyLimit") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    };
    if limit_empty {
        data.insert(
            "cloudSavingMonthlyLimit".to_string(),
            json!(CLOUD_SAVINGS_DEFAULT_MONTHLY_LIMIT),
        );
    }
    assert_cloud_saving_rule_fits(data)
}

fn read_written_runner_ids(data: &PgRow) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for key in ["runnerId", "runner"] {
        if let Some(id) = data.get(key).and_then(relation_id::read) {
            let lower = id.to_ascii_lowercase();
            if seen.insert(lower.clone()) {
                ids.push(lower);
            }
        }
    }
    ids
}

async fn find_kubernetes_agent_runners(
    ctx: &HookContext<'_>,
    runner_ids: &[String],
) -> Result<Vec<(String, String)>, DbError> {
    if runner_ids.is_empty() {
        return Ok(Vec::new());
    }
    let Some(runner_table) = find_table("Runner") else {
        return Ok(Vec::new());
    };
    let mut q = Map::new();
    q.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": runner_ids }),
    );
    let sel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
        ("hostInfo".to_string(), Value::Bool(true)),
    ]);
    let found = ctx
        .service
        .find_by(
            runner_table,
            q,
            Some(&sel),
            None,
            0,
            u32::try_from(runner_ids.len()).unwrap_or(u32::MAX),
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .filter(|row| {
            let name = row.get("name").and_then(Value::as_str);
            is_kubernetes_agent_runner_row(name, row.get("hostInfo"))
        })
        .filter_map(|row| {
            let id = row.get("_id").and_then(relation_id::read)?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Kubernetes agent")
                .to_string();
            Some((id.to_ascii_lowercase(), name))
        })
        .collect())
}

fn agent_runner_refusal(name: &str) -> DbError {
    DbError::BadData(format!(
        "Runner \"{name}\" is the in-cluster Runner the Kubernetes agent chart installed. It runs kubectl for its own cluster only, never the Bash commands a rule composes, so it cannot be this rule's Runner. OneUptime AI reaches that cluster through its Kubernetes AI agent instead (the cluster's AI → Agent page), whatever Runner the rule picks. Pick a Runner you created under Runbooks → Runners, or none."
    ))
}

async fn allow_picked_runners(
    ctx: &HookContext<'_>,
    project_ids: &[String],
    runner_ids: &[String],
) -> Result<(), DbError> {
    if runner_ids.is_empty() || project_ids.is_empty() {
        return Ok(());
    }
    let Some(runner_table) = find_table("Runner") else {
        return Ok(());
    };
    let root = InteractionProps::root_no_hooks();
    let mut seen_projects = HashSet::new();
    for pid in project_ids {
        if !seen_projects.insert(pid.to_ascii_lowercase()) {
            continue;
        }
        let mut q = Map::new();
        q.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": runner_ids }),
        );
        q.insert("projectId".to_string(), Value::String(pid.clone()));
        q.insert("isGlobalRunner".to_string(), Value::Bool(false));
        q.insert("canRunAiCommands".to_string(), Value::Bool(false));
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("hostInfo".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                runner_table,
                q,
                Some(&sel),
                None,
                0,
                u32::try_from(runner_ids.len()).unwrap_or(u32::MAX),
                &root,
                false,
            )
            .await?;
        for row in found.rows {
            let name = row.get("name").and_then(Value::as_str);
            if is_kubernetes_agent_runner_row(name, row.get("hostInfo")) {
                continue;
            }
            let Some(rid) = row.get("_id").and_then(relation_id::read) else {
                continue;
            };
            let mut uq = Map::new();
            uq.insert("_id".to_string(), Value::String(rid));
            let mut ud = PgRow::new();
            ud.insert("canRunAiCommands".to_string(), Value::Bool(true));
            let _ = ctx
                .service
                .update_by(runner_table, UpdateBy::new(uq, ud, InteractionProps::root()))
                .await;
        }
    }
    Ok(())
}

fn does_update_change_criteria(data: &PgRow) -> bool {
    if data.get("criteria").is_some_and(|v| !v.is_null()) {
        return true;
    }
    all_known_criteria_fields()
        .iter()
        .any(|field| has_criterion_value(field, data.get(*field)))
}

fn does_update_change_data_security(data: &PgRow) -> bool {
    DATA_SECURITY_WORK_SPEC
        .iter()
        .any(|(col, _, _, _)| data.contains_key(*col))
        || DATA_SECURITY_CONDITION_LIST_FIELDS
            .iter()
            .any(|field| data.contains_key(*field))
}

fn does_update_change_cloud_saving(data: &PgRow) -> bool {
    CLOUD_SAVING_RULE_COLUMNS
        .iter()
        .any(|col| data.contains_key(*col))
}

#[derive(Debug, Default)]
pub(super) struct AutoRemediationRuleHooks;

#[async_trait]
impl ModelHooks for AutoRemediationRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_mcp_servers_and_repos_fit(&create_by.data)?;

        let trigger = create_by
            .data
            .get("triggerEntityType")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        match trigger.as_deref() {
            Some(TRIGGER_DATA_SECURITY) => {
                prepare_new_data_security_rule(&mut create_by.data)?;
                assert_no_cloud_saving_work(trigger.as_deref(), &create_by.data)?;
            }
            Some(TRIGGER_CLOUD_SAVING) => {
                assert_no_data_security_work(trigger.as_deref(), &create_by.data)?;
                prepare_new_cloud_saving_rule(&mut create_by.data)?;
            }
            _ => {
                assert_no_data_security_work(trigger.as_deref(), &create_by.data)?;
                assert_no_cloud_saving_work(trigger.as_deref(), &create_by.data)?;
                assert_shape_fits(
                    create_by.data.get("investigates"),
                    create_by.data.get("fixes"),
                )?;
            }
        }

        assert_wait_fits(create_by.data.get("onlyIfOpenAfterMinutes"))?;
        assert_ai_context_fits(create_by.data.get("aiContext"))?;
        assert_criteria_fit_trigger(trigger.as_deref(), &create_by.data)?;

        let action = resolve_remediation_action_on_create(&create_by.data)?;
        create_by
            .data
            .insert("remediationAction".to_string(), Value::String(action));

        let mut all_runner_ids = read_unique_ids(create_by.data.get("commandRunners"));
        let written_runner_ids = read_written_runner_ids(&create_by.data);
        for id in &written_runner_ids {
            if !all_runner_ids.contains(id) {
                all_runner_ids.push(id.clone());
            }
        }
        let agent_runners = find_kubernetes_agent_runners(&ctx, &all_runner_ids).await?;
        if let Some((_, name)) = agent_runners.first() {
            return Err(agent_runner_refusal(name));
        }

        if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
            allow_picked_runners(&ctx, &[pid], &written_runner_ids).await?;
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_mcp_servers_and_repos_fit(&update_by.data)?;
        if update_by.data.contains_key("onlyIfOpenAfterMinutes") {
            assert_wait_fits(update_by.data.get("onlyIfOpenAfterMinutes"))?;
        }
        if update_by.data.contains_key("aiContext") {
            assert_ai_context_fits(update_by.data.get("aiContext"))?;
        }
        if update_by.data.contains_key("remediationAction") {
            assert_remediation_action(update_by.data.get("remediationAction"), true)?;
        }

        let written_runner_ids = read_written_runner_ids(&update_by.data);
        let mut all_runner_ids = read_unique_ids(update_by.data.get("commandRunners"));
        for id in &written_runner_ids {
            if !all_runner_ids.contains(id) {
                all_runner_ids.push(id.clone());
            }
        }
        let agent_runners = find_kubernetes_agent_runners(&ctx, &all_runner_ids).await?;

        let changes_shape =
            update_by.data.contains_key("investigates") || update_by.data.contains_key("fixes");
        let changes_criteria = does_update_change_criteria(&update_by.data);
        let changes_ds = does_update_change_data_security(&update_by.data);
        let changes_cs = does_update_change_cloud_saving(&update_by.data);

        if agent_runners.is_empty()
            && !changes_shape
            && !changes_criteria
            && !changes_ds
            && !changes_cs
        {
            if !written_runner_ids.is_empty() {
                if let Some(pid) = update_by.props.normalized_tenant_id() {
                    allow_picked_runners(&ctx, &[pid], &written_runner_ids).await?;
                } else {
                    let sel = Map::from_iter([
                        ("_id".to_string(), Value::Bool(true)),
                        ("projectId".to_string(), Value::Bool(true)),
                    ]);
                    let rows = ctx
                        .service
                        .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                        .await?;
                    let pids: Vec<String> = rows
                        .iter()
                        .filter_map(|r| r.get("projectId").and_then(relation_id::read))
                        .collect();
                    allow_picked_runners(&ctx, &pids, &written_runner_ids).await?;
                }
            }
            return Ok(OnUpdate::new(update_by));
        }

        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("runnerId".to_string(), Value::Bool(true)),
            ("triggerEntityType".to_string(), Value::Bool(true)),
            ("investigates".to_string(), Value::Bool(true)),
            ("fixes".to_string(), Value::Bool(true)),
            ("dataSecurityAnalyze".to_string(), Value::Bool(true)),
            ("dataSecurityContain".to_string(), Value::Bool(true)),
            ("dataSecurityFix".to_string(), Value::Bool(true)),
            ("dataSecurityJudge".to_string(), Value::Bool(true)),
            ("cloudSavingAutonomy".to_string(), Value::Bool(true)),
            ("cloudSavingMonthlyLimit".to_string(), Value::Bool(true)),
            ("cloudSavingActionGroups".to_string(), Value::Bool(true)),
            ("cloudSavingEnvironments".to_string(), Value::Bool(true)),
            ("cloudSavingProviders".to_string(), Value::Bool(true)),
            ("criteria".to_string(), Value::Bool(true)),
        ]);
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;

        let mut project_ids = Vec::new();
        for rule in &rules {
            if let Some(pid) = rule.get("projectId").and_then(relation_id::read) {
                project_ids.push(pid);
            }
            let trigger = rule.get("triggerEntityType").and_then(Value::as_str);
            let is_ds = trigger == Some(TRIGGER_DATA_SECURITY);
            let is_cs = trigger == Some(TRIGGER_CLOUD_SAVING);

            if changes_cs || (changes_criteria && is_cs) {
                if is_cs {
                    let mut merged = rule.clone();
                    for (k, v) in &update_by.data {
                        merged.insert(k.clone(), v.clone());
                    }
                    assert_cloud_saving_rule_fits(&merged)?;
                } else {
                    assert_no_cloud_saving_work(trigger, &update_by.data)?;
                }
            }
            if changes_ds {
                if is_ds {
                    let mut merged = rule.clone();
                    for (k, v) in &update_by.data {
                        merged.insert(k.clone(), v.clone());
                    }
                    assert_data_security_rule_fits(&merged)?;
                } else {
                    assert_no_data_security_work(trigger, &update_by.data)?;
                }
            }
            if changes_shape && !is_ds && !is_cs {
                let eff_inv = if update_by.data.contains_key("investigates") {
                    update_by.data.get("investigates")
                } else {
                    rule.get("investigates")
                };
                let eff_fix = if update_by.data.contains_key("fixes") {
                    update_by.data.get("fixes")
                } else {
                    rule.get("fixes")
                };
                assert_shape_fits(eff_inv, eff_fix)?;
            }
            if changes_criteria {
                assert_criteria_fit_trigger(trigger, &update_by.data)?;
            }
        }

        for (agent_id, agent_name) in &agent_runners {
            let held_by_all = !rules.is_empty()
                && rules.iter().all(|rule| {
                    rule.get("runnerId")
                        .and_then(relation_id::read)
                        .is_some_and(|rid| rid.eq_ignore_ascii_case(agent_id))
                });
            if !held_by_all {
                return Err(agent_runner_refusal(agent_name));
            }
        }

        if let Some(pid) = update_by.props.normalized_tenant_id() {
            allow_picked_runners(&ctx, &[pid], &written_runner_ids).await?;
        } else {
            allow_picked_runners(&ctx, &project_ids, &written_runner_ids).await?;
        }

        Ok(OnUpdate::new(update_by))
    }
}
