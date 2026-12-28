//! Full rule-engine execution for `POST /network-site-assignment-rule/{ruleId}/run` and
//! `POST /network-device-label-rule/{ruleId}/run` (`#16549`).
//!
//! Evaluates modern JSONB `criteria` as well as legacy columns, enforces `isEnabled`, respects
//! Dashboard's `reassignDevicesAlreadyInASite` flag, matches `sysName` and `dnsName`, applies
//! `priority DESC, createdAt ASC, _id ASC` tie-breaking, scopes labels strictly to the project,
//! and routes device mutations through `PgService` so hooks and audit logs run.

use super::discovery_and_rules::read_boolean_flag;
use super::rbac::pg_service_for;
use crate::network_parity::request_network_site_rollups;
use crate::network_rule_matching::{
    criteria_matches, matches_text_operator, rule_pattern_matches, RuleCriteriaFilter,
    RuleCriteriaOperator,
};
use crate::network_site_assignment::{SiteRule, SiteTarget};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::Json;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgRow as DbPgRow};
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_DEVICES_PER_RULE_RUN: usize = 10_000;
const MAX_SITE_RULES_PER_PROJECT: i64 = 10_000;

/// Builds root-write `InteractionProps` that still credits the human/principal caller in audit
/// logs (Node's `RuleRunWriteProps.get(props)`).
fn rule_run_write_props(caller: &InteractionProps, project_id: &str) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..caller.on_behalf_of()
    }
}

/// Whether a rule's JSONB `criteria` explicitly marks the rule disabled (`criteria.isEnabled == false`).
fn is_criteria_disabled(criteria: Option<&Value>) -> bool {
    criteria
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("isEnabled"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// Reads the site reassignment flag: Dashboard sends `reassignDevicesAlreadyInASite`; if absent
/// or null, tolerate legacy `overwriteExisting` fallback while still enforcing strict booleans.
pub(super) fn read_reassign_existing_flag(
    payload: &Map<String, Value>,
) -> Result<bool, DomainError> {
    if matches!(
        payload.get("reassignDevicesAlreadyInASite"),
        Some(v) if !v.is_null()
    ) {
        return read_boolean_flag(payload, "reassignDevicesAlreadyInASite");
    }
    if matches!(payload.get("overwriteExisting"), Some(v) if !v.is_null()) {
        return read_boolean_flag(payload, "overwriteExisting");
    }
    Ok(false)
}

/// Executes `POST /network-site-assignment-rule/{ruleId}/run` against PostgreSQL.
pub(super) async fn execute_site_assignment_rule_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    rule_uuid: Uuid,
    props: &InteractionProps,
    payload: &Map<String, Value>,
) -> Result<Json<Value>, DomainError> {
    let reassign_existing = read_reassign_existing_flag(payload)?;

    // Load all project rules in exact winning precedence order: highest priority first, then
    // earliest createdAt, then lowest _id (Node's CidrMatchUtil.pickRule).
    let rule_rows = sqlx::query(
        r#"SELECT "_id", "siteId", "criteria", "subnetCidr", "hostnamePattern"
           FROM "NetworkSiteAssignmentRule"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
           ORDER BY "priority" DESC NULLS LAST, "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(pid)
    .bind(MAX_SITE_RULES_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading site assignment rules: {e}")))?;

    struct LoadedSiteRule {
        id: Uuid,
        rule: SiteRule,
        disabled: bool,
    }

    let mut rules = Vec::with_capacity(rule_rows.len());
    for row in rule_rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(format!("Invalid rule _id: {e}")))?;
        let site_id: Option<Uuid> = row.try_get("siteId").ok().flatten();
        let criteria: Option<Value> = row.try_get("criteria").ok().flatten();
        let subnet_cidr: Option<String> = row.try_get("subnetCidr").ok().flatten();
        let hostname_pattern: Option<String> = row.try_get("hostnamePattern").ok().flatten();
        let disabled = is_criteria_disabled(criteria.as_ref());
        rules.push(LoadedSiteRule {
            id,
            rule: SiteRule {
                site_id,
                criteria,
                subnet_cidr,
                hostname_pattern,
            },
            disabled,
        });
    }

    let target_rule = rules
        .iter()
        .find(|candidate| candidate.id == rule_uuid)
        .ok_or_else(|| DomainError::NotFound("Site assignment rule not found.".to_string()))?;

    if target_rule.disabled {
        return Err(DomainError::BadData(
            "This site assignment rule is disabled. Enable it before running it.".to_string(),
        ));
    }

    let target_site_id = target_rule.rule.site_id.ok_or_else(|| {
        DomainError::BadData("This assignment rule has no site to assign devices to.".to_string())
    })?;

    let site_in_project: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "NetworkSite"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(target_site_id)
    .bind(pid)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed checking target site: {e}")))?;
    if !site_in_project {
        return Err(DomainError::BadData(
            "This network site assignment rule's site is not in this project.".to_string(),
        ));
    }

    let device_rows = sqlx::query(
        r#"SELECT "_id", "siteId", "hostname", "sysName", "name", "dnsName"
           FROM "NetworkDevice"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(pid)
    .bind(i64::try_from(MAX_DEVICES_PER_RULE_RUN + 1).unwrap_or(10_001))
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading devices for rule run: {e}")))?;

    let is_truncated = device_rows.len() > MAX_DEVICES_PER_RULE_RUN;
    let service = pg_service_for(state, pool);
    let device_table = find_table("NetworkDevice")
        .ok_or_else(|| DomainError::Internal("NetworkDevice table descriptor missing.".into()))?;
    let write_props = rule_run_write_props(props, project_id);

    let mut devices_evaluated = 0usize;
    let mut devices_matched = 0usize;
    let mut devices_assigned = 0usize;
    let mut already_in_rule_site = 0usize;
    let mut skipped_another_site = 0usize;
    let mut claimed_higher = 0usize;
    let mut devices_failed = 0usize;
    let mut touched_sites: HashSet<Uuid> = HashSet::new();
    let evaluation = RuleEvaluation::of("NetworkSiteAssignmentRule", Some(pid));

    for dr in device_rows.into_iter().take(MAX_DEVICES_PER_RULE_RUN) {
        devices_evaluated += 1;
        let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
            devices_failed += 1;
            continue;
        };
        let current_site: Option<Uuid> = dr.try_get("siteId").ok().flatten();
        let hostname: Option<String> = dr.try_get("hostname").ok().flatten();
        let sys_name: Option<String> = dr.try_get("sysName").ok().flatten();
        let name: Option<String> = dr.try_get("name").ok().flatten();
        let dns_name: Option<String> = dr.try_get("dnsName").ok().flatten();

        let target = SiteTarget {
            hostname: hostname.as_deref(),
            sys_name: sys_name.as_deref(),
            name: name.as_deref(),
            dns_name: dns_name.as_deref(),
        };

        if !evaluation.matches(|| target_rule.rule.matches(&target)) {
            continue;
        }
        devices_matched += 1;

        if current_site == Some(target_site_id) {
            already_in_rule_site += 1;
            continue;
        }
        if current_site.is_some() && !reassign_existing {
            skipped_another_site += 1;
            continue;
        }

        let winner = evaluation.work(|| {
            rules
                .iter()
                .find(|candidate| !candidate.disabled && candidate.rule.matches(&target))
        });
        let winner_id = winner.map(|candidate| candidate.id);
        if winner_id != Some(rule_uuid) {
            claimed_higher += 1;
            continue;
        }

        let mut patch = DbPgRow::new();
        patch.insert("siteId".to_string(), json!(target_site_id.to_string()));
        match service
            .update_one_by_id(device_table, did, patch, None, &write_props)
            .await
        {
            Ok(written) if written > 0 => {
                devices_assigned += 1;
                touched_sites.insert(target_site_id);
                if let Some(prev) = current_site {
                    touched_sites.insert(prev);
                }
            }
            Ok(_) | Err(_) => {
                devices_failed += 1;
            }
        }
    }

    if devices_assigned > 0 {
        let touched: Vec<Uuid> = touched_sites.into_iter().collect();
        request_network_site_rollups(pool, pid, &touched).await;
    }

    Ok(Json(json!({
        "devicesEvaluated": devices_evaluated,
        "devicesMatched": devices_matched,
        "devicesAssigned": devices_assigned,
        "devicesAlreadyInRuleSite": already_in_rule_site,
        "devicesSkippedAlreadyInAnotherSite": skipped_another_site,
        "devicesClaimedByHigherPriorityRule": claimed_higher,
        "devicesFailed": devices_failed,
        "isTruncated": is_truncated,
    })))
}

struct LabelRuleCandidate {
    criteria: Option<Value>,
    match_label_ids: HashSet<String>,
    name_pattern: Option<String>,
    description_pattern: Option<String>,
}

fn matches_relation_operator(actual_ids: &HashSet<String>, filter: &RuleCriteriaFilter) -> bool {
    let Some(arr) = filter.value.as_array() else {
        return false;
    };
    let expected: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if expected.is_empty() {
        return false;
    }
    match filter.operator {
        RuleCriteriaOperator::HasAnyOf => expected.iter().any(|id| actual_ids.contains(id)),
        RuleCriteriaOperator::HasAllOf => expected.iter().all(|id| actual_ids.contains(id)),
        RuleCriteriaOperator::HasNoneOf => expected.iter().all(|id| !actual_ids.contains(id)),
        _ => false,
    }
}

fn label_rule_matches_device(
    rule: &LabelRuleCandidate,
    name: &str,
    description: &str,
    device_label_ids: &HashSet<String>,
) -> bool {
    if let Some(criteria) = rule.criteria.as_ref().filter(|v| !v.is_null()) {
        return criteria_matches(criteria, true, |filter| match filter.field.as_str() {
            "networkDeviceNamePattern" => matches_text_operator(
                Some(name),
                &filter.value_text(),
                filter.operator,
                |actual, pattern| rule_pattern_matches(actual, Some(pattern)),
            ),
            "networkDeviceDescriptionPattern" => matches_text_operator(
                Some(description),
                &filter.value_text(),
                filter.operator,
                |actual, pattern| rule_pattern_matches(actual, Some(pattern)),
            ),
            "networkDeviceLabels" => matches_relation_operator(device_label_ids, filter),
            _ => false,
        });
    }

    if !rule.match_label_ids.is_empty()
        && !rule
            .match_label_ids
            .iter()
            .any(|id| device_label_ids.contains(id))
    {
        return false;
    }
    if let Some(pat) = rule
        .name_pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !rule_pattern_matches(Some(name), Some(pat)) {
            return false;
        }
    }
    if let Some(pat) = rule
        .description_pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !rule_pattern_matches(Some(description), Some(pat)) {
            return false;
        }
    }
    true
}

/// Executes `POST /network-device-label-rule/{ruleId}/run` against PostgreSQL.
pub(super) async fn execute_label_rule_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    rule_uuid: Uuid,
    props: &InteractionProps,
) -> Result<Json<Value>, DomainError> {
    let rule_row = sqlx::query(
        r#"SELECT "_id", "isEnabled", "criteria",
                  "networkDeviceNamePattern", "networkDeviceDescriptionPattern"
           FROM "NetworkDeviceLabelRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_uuid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading label rule: {e}")))?
    .ok_or_else(|| DomainError::NotFound("Network device label rule not found.".to_string()))?;

    let is_enabled: bool = rule_row.try_get("isEnabled").unwrap_or(false);
    let criteria: Option<Value> = rule_row.try_get("criteria").ok().flatten();
    if !is_enabled || is_criteria_disabled(criteria.as_ref()) {
        return Err(DomainError::BadData(
            "This label rule is disabled. Enable it before running it.".to_string(),
        ));
    }

    let match_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "NetworkDeviceLabelRuleNetworkDeviceLabel"
           WHERE "networkDeviceLabelRuleId" = $1"#,
    )
    .bind(rule_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading label rule match labels: {e}")))?;

    let named_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "NetworkDeviceLabelRuleLabelToAdd"
           WHERE "networkDeviceLabelRuleId" = $1"#,
    )
    .bind(rule_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading labels to add: {e}")))?;

    if named_labels.is_empty() {
        return Err(DomainError::BadData(
            "This label rule has no labels to add, so running it would do nothing.".to_string(),
        ));
    }

    // Scope labelsToAdd strictly to Label rows belonging to this project (never attach a foreign
    // tenant's label ID).
    let scoped_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Label"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(&named_labels)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed scoping labels to project: {e}")))?;

    if scoped_labels.is_empty() {
        return Err(DomainError::BadData(
            "None of this label rule's labels are in this project, so running it would do nothing. Edit the rule and pick its labels again."
                .to_string(),
        ));
    }

    let candidate = LabelRuleCandidate {
        criteria,
        match_label_ids: match_labels
            .into_iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect(),
        name_pattern: rule_row.try_get("networkDeviceNamePattern").ok().flatten(),
        description_pattern: rule_row
            .try_get("networkDeviceDescriptionPattern")
            .ok()
            .flatten(),
    };

    let device_rows = sqlx::query(
        r#"SELECT "_id", "name", COALESCE("description", '') AS "description"
           FROM "NetworkDevice"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(pid)
    .bind(i64::try_from(MAX_DEVICES_PER_RULE_RUN + 1).unwrap_or(10_001))
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading devices for label rule: {e}")))?;

    let is_truncated = device_rows.len() > MAX_DEVICES_PER_RULE_RUN;
    let page_devices: Vec<(Uuid, String, String)> = device_rows
        .into_iter()
        .take(MAX_DEVICES_PER_RULE_RUN)
        .filter_map(|dr| {
            let did = dr.try_get::<Uuid, _>("_id").ok()?;
            let name: String = dr.try_get("name").unwrap_or_default();
            let desc: String = dr.try_get("description").unwrap_or_default();
            Some((did, name, desc))
        })
        .collect();

    let page_ids: Vec<Uuid> = page_devices.iter().map(|(id, _, _)| *id).collect();
    let existing_pairs: Vec<(Uuid, Uuid)> = if page_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"SELECT "networkDeviceId", "labelId"
               FROM "NetworkDeviceLabel"
               WHERE "networkDeviceId" = ANY($1)"#,
        )
        .bind(&page_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading existing device labels: {e}")))?
    };

    let mut labels_by_device: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (did, lid) in existing_pairs {
        labels_by_device.entry(did).or_default().push(lid);
    }

    let service = pg_service_for(state, pool);
    let device_table = find_table("NetworkDevice")
        .ok_or_else(|| DomainError::Internal("NetworkDevice table descriptor missing.".into()))?;
    let write_props = rule_run_write_props(props, project_id);

    let mut devices_evaluated = 0usize;
    let mut devices_matched = 0usize;
    let mut devices_labeled = 0usize;
    let mut labels_attached = 0usize;
    let mut labels_failed = 0usize;
    let evaluation = RuleEvaluation::of("NetworkDeviceLabelRule", Some(pid));

    for (did, name, desc) in page_devices {
        devices_evaluated += 1;
        let existing = labels_by_device.get(&did).cloned().unwrap_or_default();
        let existing_set: HashSet<String> = existing
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();

        if !evaluation
            .matches(|| label_rule_matches_device(&candidate, &name, &desc, &existing_set))
        {
            continue;
        }
        devices_matched += 1;

        let missing: Vec<Uuid> = scoped_labels
            .iter()
            .copied()
            .filter(|lid| !existing.contains(lid))
            .collect();
        if missing.is_empty() {
            continue;
        }

        let mut merged: Vec<String> = existing.iter().map(Uuid::to_string).collect();
        for lid in &missing {
            merged.push(lid.to_string());
        }
        let mut patch = DbPgRow::new();
        patch.insert("labels".to_string(), json!(merged));

        match service
            .update_one_by_id(device_table, did, patch, None, &write_props)
            .await
        {
            Ok(written) if written > 0 => {
                devices_labeled += 1;
                labels_attached += missing.len();
            }
            Ok(_) | Err(_) => {
                labels_failed += missing.len();
            }
        }
    }

    Ok(Json(json!({
        "devicesEvaluated": devices_evaluated,
        "devicesMatched": devices_matched,
        "devicesLabeled": devices_labeled,
        "labelsAttached": labels_attached,
        "labelsFailed": labels_failed,
        "isTruncated": is_truncated,
    })))
}
