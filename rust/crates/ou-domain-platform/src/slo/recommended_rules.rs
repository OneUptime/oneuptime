//! "Add recommended rules": says which of the recommended burn rate rules SLOs are missing, and
//! gives them those (`ServiceLevelObjectiveBurnRateRuleService.addMissingRecommendedRules` and
//! `addMissingRecommendedRulesToMany`).
//!
//! - Never twice: what an SLO is missing is worked out while holding a lock for that SLO, so a
//!   second request (a double click, a second tab, a retry) waits for the first and finds
//!   nothing left to add.
//! - As far as it goes: the rules are created one at a time, each as the caller, and the first
//!   that cannot be created stops the SLO's add. The ones created before it stay, and the bulk
//!   add names them; asking again adds what is still missing.

use super::recommended_adds::{
    read_slo_id, store_failure, to_its_end, Adder, Recommendation, SLO_NOT_FOUND,
};
use super::routes::{get_slo_as_caller, read_bulk_slo_ids, refused_bulk_result};
use super::{
    missing_recommended_burn_rate_rules, recommended_burn_rate_rule_to_json,
    RecommendedBurnRateRule,
};
use crate::pg_store;
use crate::security_data_hooks::common::object;
use crate::served_route::answer;
use crate::service_map_details::request_id_of;
use crate::state::{PlatformDomainState, SloBurnRateRuleRecord, SloRecord, SloWindowType};
use crate::{
    assert_authenticated_project_principal, assert_table_permission, PlatformError, RequestHeaders,
};
use axum::extract::State;
use axum::response::Response;
use axum::Json;
use ou_db_pg::{DatabaseRequestType, DbError};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const BURN_RATE_RULE_TABLE: &str = "ServiceLevelObjectiveBurnRateRule";

const READ_REFUSAL: &str =
    "Seeing which recommended burn rate rules an SLO is missing takes a role that can read SLO burn rate rules.";

static RECOMMENDED_RULES: Recommendation = Recommendation {
    name: "burn rate rules",
    table: BURN_RATE_RULE_TABLE,
    refusal: "Adding recommended burn rate rules takes a role that can create SLO burn rate rules.",
    lock_namespace: "ServiceLevelObjectiveBurnRateRuleService.addMissingRecommendedRules",
    bulk_add_failed: "The recommended rules could not all be added to this SLO. Adding them again adds only what is still missing.",
};

/// An alert severity of a project.
struct Severity {
    id: Uuid,
    name: String,
}

/// The project's alert severities, from the most severe. An archived one is left out: OneUptime
/// never picks it by itself.
async fn severities_of(
    state: &PlatformDomainState,
    project_id: &str,
) -> Result<Vec<Severity>, PlatformError> {
    let (Some(pool), Some(project)) = (state.store.pg_pool(), pg_store::id_of(project_id)) else {
        return Ok(Vec::new());
    };
    let severities: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name"
           FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
           ORDER BY "order", "createdAt""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(pg_store::failed)?;
    Ok(severities
        .into_iter()
        .map(|(id, name)| Severity { id, name })
        .collect())
}

/// The severity a rule raises at (`pickSloRecommendedAlertSeverities`): a ticket at the least
/// severe, a page at the most severe.
fn severity_for<'a>(
    rule: &RecommendedBurnRateRule,
    severities: &'a [Severity],
) -> Option<&'a Severity> {
    if rule.alert_severity == "LeastSevere" {
        severities.last()
    } else {
        severities.first()
    }
}

fn rule_json(
    rule: &RecommendedBurnRateRule,
    severity: Option<&Severity>,
    id: Option<&str>,
) -> Value {
    let name = severity
        .map(|severity| severity.name.trim())
        .filter(|name| !name.is_empty());
    recommended_burn_rate_rule_to_json(rule, name, id)
}

/// The recommended rules an SLO is missing, judged from every rule it has.
async fn missing_rules(
    state: &PlatformDomainState,
    slo_id: &str,
    window_type: SloWindowType,
    window_days: Option<u32>,
) -> Result<Vec<RecommendedBurnRateRule>, PlatformError> {
    let existing = state.store.list_burn_rate_rules(slo_id).await?;
    Ok(missing_recommended_burn_rate_rules(
        window_type,
        window_days,
        &existing,
    ))
}

/// What `slo` is missing, each rule with the severity it would raise at. `severities` are the
/// project's, read once something is missing and kept for the next SLO.
async fn missing_rules_json(
    state: &PlatformDomainState,
    slo: &SloRecord,
    severities: &mut Option<Vec<Severity>>,
) -> Result<Vec<Value>, PlatformError> {
    let missing = missing_rules(state, &slo.id, slo.window_type, slo.window_days).await?;
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    if severities.is_none() {
        *severities = Some(severities_of(state, &slo.project_id).await?);
    }
    let severities = severities.as_deref().unwrap_or_default();
    Ok(missing
        .iter()
        .map(|rule| rule_json(rule, severity_for(rule, severities), None))
        .collect())
}

/// The rules an SLO got, and how adding them ended.
struct AddedRules {
    rules: Vec<Value>,
    ended: Result<(), DbError>,
}

/// A caller who may create burn rate rules in their project.
struct RuleAdder(Adder);

impl RuleAdder {
    /// Adds the recommended rules the SLO is missing, and only those.
    async fn add_missing_rules(&self, slo_id: Uuid) -> AddedRules {
        let add = async {
            let mut rules = Vec::new();
            let ended = self.add_each(slo_id, &mut rules).await;
            AddedRules { rules, ended }
        };
        self.0.in_turn(slo_id, add).await
    }

    /// Creates each missing rule and puts it into `added`, up to the first that fails. The SLO is
    /// read as the caller; its rules are read as OneUptime, so that one the caller may not read
    /// is not added a second time.
    async fn add_each(&self, slo_id: Uuid, added: &mut Vec<Value>) -> Result<(), DbError> {
        let state = &self.0.state;
        let (window_type, window_days) = self.0.window_of(slo_id).await?;
        let missing = missing_rules(state, &slo_id.to_string(), window_type, window_days)
            .await
            .map_err(store_failure)?;
        if missing.is_empty() {
            return Ok(());
        }
        // Without them a ticket rule would be added that pages, so a failed read adds nothing.
        let severities = severities_of(state, &self.0.project_id)
            .await
            .map_err(store_failure)?;
        for rule in &missing {
            let severity = severity_for(rule, &severities);
            let id = self.create_rule(slo_id, rule, severity).await?;
            added.push(rule_json(rule, severity, id.as_deref()));
        }
        Ok(())
    }

    /// Creates `rule` as the caller and gives back its id. Only what the recommendation says is
    /// set, so that it raises an alert and declares no incident, as a rule made by hand does.
    async fn create_rule(
        &self,
        slo_id: Uuid,
        rule: &RecommendedBurnRateRule,
        severity: Option<&Severity>,
    ) -> Result<Option<String>, DbError> {
        let project_id = &self.0.project_id;
        let Some(service) = self.0.service() else {
            let record = SloBurnRateRuleRecord {
                id: Uuid::new_v4().to_string(),
                slo_id: slo_id.to_string(),
                project_id: project_id.clone(),
                name: rule.name.clone(),
                budget_percentage: rule.budget_percentage,
                burn_rate_threshold: rule.burn_rate_threshold,
                long_window_in_minutes: rule.long_window_in_minutes,
                short_window_in_minutes: rule.short_window_in_minutes,
                refire_suppression_minutes: rule.refire_suppression_minutes,
                alert_severity: rule.alert_severity.clone(),
                is_enabled: true,
            };
            let id = record.id.clone();
            let kept = self.0.state.store.add_burn_rate_rules(vec![record]).await;
            return kept.map(|()| Some(id)).map_err(store_failure);
        };
        let mut row = object([
            ("projectId", json!(project_id)),
            ("serviceLevelObjectiveId", json!(slo_id.to_string())),
            ("name", json!(rule.name)),
            ("isEnabled", json!(true)),
            ("burnRateThreshold", json!(rule.burn_rate_threshold)),
            ("longWindowInMinutes", json!(rule.long_window_in_minutes)),
            ("shortWindowInMinutes", json!(rule.short_window_in_minutes)),
        ]);
        if let Some(minutes) = rule.refire_suppression_minutes {
            row.insert("refireSuppressionMinutes".to_string(), json!(minutes));
        }
        if let Some(severity) = severity {
            row.insert(
                "alertSeverityId".to_string(),
                json!(severity.id.to_string()),
            );
        }
        self.0.create(&service, row).await
    }

    /// Each SLO's own answer, one after another: one SLO's refusal or failure never stops the
    /// next.
    async fn add_to_many(&self, slo_ids: Vec<String>) -> Vec<Value> {
        let mut results = Vec::with_capacity(slo_ids.len());
        for slo_id in slo_ids {
            let added = match Uuid::parse_str(&slo_id) {
                Ok(id) => self.add_missing_rules(id).await,
                Err(_) => AddedRules {
                    rules: Vec::new(),
                    ended: Err(DbError::NotFound(SLO_NOT_FOUND.to_string())),
                },
            };
            results.push(self.bulk_result(&slo_id, added));
        }
        results
    }

    /// What a bulk add says of one SLO (`sloBulkRecommendedRulesResultToJSON`).
    fn bulk_result(&self, slo_id: &str, added: AddedRules) -> Value {
        let was_anything_added = !added.rules.is_empty();
        let (status, message) = match &added.ended {
            Ok(()) if was_anything_added => ("Added", None),
            Ok(()) => ("NothingMissing", None),
            Err(error) => {
                let (status, message) = self.0.why_not_added(slo_id, error, was_anything_added);
                (status, Some(message))
            }
        };
        json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": added.rules,
            "message": message,
        })
    }
}

/// `POST /service-level-objective-burn-rate-rule/recommended-rules`: the recommended rules the
/// SLO is missing. Nothing is written.
pub(super) async fn recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Read,
        READ_REFUSAL,
    )?;
    let slo_id = read_slo_id(&body)?.to_string();
    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound(SLO_NOT_FOUND.to_string()))?;
    let rules = missing_rules_json(&state, &slo, &mut None).await?;
    Ok(Json(json!({ "rules": rules })))
}

/// `POST /service-level-objective-burn-rate-rule/recommended-rules/add`: adds the rules the SLO is
/// missing, and answers with what it added. Asking again adds nothing.
pub(super) async fn add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let adder = RuleAdder(Adder::begin(&RECOMMENDED_RULES, state, &headers).await?);
    let slo_id = read_slo_id(&body)?;
    let added = to_its_end(async move { adder.add_missing_rules(slo_id).await })
        .await
        .and_then(|added| added.ended.map(|()| json!({ "rules": added.rules })));
    Ok(answer(added, request_id_of(&headers)))
}

/// `POST /service-level-objective-burn-rate-rule/recommended-rules/bulk`: what each of many SLOs
/// is missing. Nothing is written.
pub(super) async fn bulk_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Read,
        READ_REFUSAL,
    )?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    let mut severities = None;
    for slo_id in slo_ids {
        let found = get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id).await;
        let slo = match found {
            Ok(Some(slo)) => slo,
            Ok(None)
            | Err(
                PlatformError::NotAuthorized(_)
                | PlatformError::Refused {
                    code: ExceptionCode::PaymentRequiredException,
                    ..
                },
            ) => {
                results.push(refused_bulk_result(&slo_id, "rules"));
                continue;
            }
            Err(error) => return Err(error),
        };
        let rules = missing_rules_json(&state, &slo, &mut severities).await?;
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": if rules.is_empty() { "NothingMissing" } else { "Missing" },
            "rules": rules,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

/// `POST /service-level-objective-burn-rate-rule/recommended-rules/bulk/add`: adds what each of
/// many SLOs is missing, each answered in the order named.
pub(super) async fn bulk_add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let adder = RuleAdder(Adder::begin(&RECOMMENDED_RULES, state, &headers).await?);
    let slo_ids = read_bulk_slo_ids(&body)?;
    let results = to_its_end(async move { adder.add_to_many(slo_ids).await })
        .await
        .map(|results| json!({ "results": results }));
    Ok(answer(results, request_id_of(&headers)))
}
