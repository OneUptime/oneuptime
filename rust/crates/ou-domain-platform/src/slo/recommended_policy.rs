//! "Use the recommended policy": gives SLOs the recommended error budget policy tiers they are
//! missing (`ServiceLevelObjectiveErrorBudgetPolicyTierService.addMissingRecommendedTiers` and
//! `addMissingRecommendedTiersToMany`).
//!
//! Each tier is created as the caller through the database service, as one added by hand is: the
//! same permissions decide, the same hooks check it and ask for the SLO to be evaluated again,
//! and the audit log and the workflows hear of it.
//!
//! - Never twice: what an SLO is missing is worked out while holding a lock for that SLO, so a
//!   second request (a double click, a second tab, a retry) waits for the first and finds
//!   nothing left to add. Without the lock the database refuses a second tier at a threshold.
//! - All or nothing: when a tier cannot be created, the ones this request created before it are
//!   deleted again. Half a policy lacks its last tier, the one that freezes deployments.

use super::recommended_adds::{
    read_slo_id, store_failure, to_its_end, Adder, Recommendation, SLO_NOT_FOUND,
};
use super::routes::{read_bulk_slo_ids, POLICY_TIER_TABLE};
use super::{
    is_slo_recommended_policy_offered, recommended_policy_tier_to_json,
    slo_recommended_policy_standing, RecommendedPolicyTier, SloRecommendedPolicyStanding,
    SloRecommendedPolicyState,
};
use crate::security_data_hooks::common::{object, table};
use crate::served_route::answer;
use crate::service_map_details::request_id_of;
use crate::state::{PlatformDomainState, SloErrorBudgetPolicyTierRecord};
use crate::{PlatformError, RequestHeaders};
use axum::extract::State;
use axum::response::Response;
use axum::Json;
use ou_db_pg::{DbError, DeleteBy, InteractionProps};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

static RECOMMENDED_POLICY: Recommendation = Recommendation {
    name: "error budget policy tiers",
    table: POLICY_TIER_TABLE,
    refusal: "Using the recommended error budget policy takes a role that can create SLO error budget policy tiers.",
    lock_namespace: "ServiceLevelObjectiveErrorBudgetPolicyTierService.addMissingRecommendedTiers",
    bulk_add_failed: "The recommended policy could not be added to this SLO, so nothing was added. Adding it again adds what is missing.",
};

/// What adding the recommended policy did to an SLO.
struct AddedPolicy {
    /// Where its policy stood before.
    state: SloRecommendedPolicyState,
    /// The tiers it got, each with its new id.
    tiers: Vec<(RecommendedPolicyTier, Option<String>)>,
}

impl AddedPolicy {
    fn tiers_json(&self) -> Vec<Value> {
        self.tiers
            .iter()
            .map(|(tier, id)| recommended_policy_tier_to_json(tier, id.as_deref()))
            .collect()
    }
}

/// A caller who may create tiers in their project.
struct PolicyAdder(Adder);

impl PolicyAdder {
    /// Adds the recommended tiers the SLO is missing, and only those. With `only_when_offered`
    /// an SLO that has a policy of its own is left as it is, which is decided from the tiers it
    /// has once the lock is held.
    async fn add_missing_tiers(
        &self,
        slo_id: Uuid,
        only_when_offered: bool,
    ) -> Result<AddedPolicy, DbError> {
        let add = self.add_in_turn(slo_id, only_when_offered);
        self.0.in_turn(slo_id, add).await
    }

    async fn add_in_turn(
        &self,
        slo_id: Uuid,
        only_when_offered: bool,
    ) -> Result<AddedPolicy, DbError> {
        let standing = self.standing(slo_id).await?;
        let mut added = AddedPolicy {
            state: standing.state,
            tiers: Vec::with_capacity(standing.missing_tiers.len()),
        };
        if only_when_offered && !is_slo_recommended_policy_offered(standing.state) {
            return Ok(added);
        }
        for tier in standing.missing_tiers {
            match self.create_tier(slo_id, &tier).await {
                Ok(id) => added.tiers.push((tier, id)),
                Err(error) => {
                    // Still under the lock: a request waiting for it finds the SLO as it was.
                    self.delete_tiers(slo_id, &added).await;
                    return Err(error);
                }
            }
        }
        Ok(added)
    }

    /// Where the SLO's policy stands against the recommended one. The SLO is read as the caller,
    /// so one they may not read is not found; its tiers are read as OneUptime, so that one the
    /// caller may not read is not added a second time.
    async fn standing(&self, slo_id: Uuid) -> Result<SloRecommendedPolicyStanding, DbError> {
        self.0.window_of(slo_id).await?;
        let store = &self.0.state.store;
        let existing = store.list_policy_tiers(&slo_id.to_string()).await;
        Ok(slo_recommended_policy_standing(
            &existing.map_err(store_failure)?,
        ))
    }

    /// Creates `tier` as the caller, with every output left off, and gives back its id.
    async fn create_tier(
        &self,
        slo_id: Uuid,
        tier: &RecommendedPolicyTier,
    ) -> Result<Option<String>, DbError> {
        let Some(service) = self.0.service() else {
            let record = SloErrorBudgetPolicyTierRecord {
                id: Uuid::new_v4().to_string(),
                slo_id: slo_id.to_string(),
                project_id: self.0.project_id.clone(),
                name: tier.name.clone(),
                threshold_percentage: tier.threshold_percentage,
                what_we_do: tier.what_we_do.clone(),
                freezes_deployments: tier.freezes_deployments,
            };
            let id = record.id.clone();
            let kept = self.0.state.store.add_policy_tiers(vec![record]).await;
            return kept.map(|()| Some(id)).map_err(store_failure);
        };
        let row = object([
            ("projectId", json!(self.0.project_id)),
            ("serviceLevelObjectiveId", json!(slo_id.to_string())),
            ("name", json!(tier.name)),
            ("thresholdPercentage", json!(tier.threshold_percentage)),
            ("whatWeDo", json!(tier.what_we_do)),
            ("freezesDeployments", json!(tier.freezes_deployments)),
            ("isEnabled", json!(true)),
        ]);
        self.0.create(&service, row).await
    }

    /// Deletes the tiers a request added before one of its creates failed: by the ids its own
    /// creates gave back, never a tier somebody else added meanwhile. It is done as OneUptime,
    /// with the delete's hooks, for whoever may add tiers need not be allowed to delete them. A
    /// failure is logged: what the caller is told is why the create was refused.
    async fn delete_tiers(&self, slo_id: Uuid, added: &AddedPolicy) {
        let Some(service) = self.0.service() else {
            return;
        };
        for tier_id in added.tiers.iter().filter_map(|(_, id)| id.as_deref()) {
            let mut delete_by = DeleteBy::new(
                object([
                    ("_id", json!(tier_id)),
                    ("projectId", json!(self.0.project_id)),
                    ("serviceLevelObjectiveId", json!(slo_id.to_string())),
                ]),
                InteractionProps::root(),
            );
            delete_by.limit = 1;
            let deleted = match table(POLICY_TIER_TABLE) {
                Ok(tiers) => service.delete_by(tiers, delete_by).await,
                Err(error) => Err(error),
            };
            if let Err(error) = deleted {
                tracing::error!(
                    project_id = %self.0.project_id,
                    %slo_id,
                    %tier_id,
                    %error,
                    "could not remove an error budget policy tier after adding the recommended policy failed; the SLO keeps it"
                );
            }
        }
    }

    /// Each SLO's own answer, one after another: one SLO's refusal or failure never stops the
    /// next.
    async fn add_to_many(&self, slo_ids: Vec<String>) -> Vec<Value> {
        let mut results = Vec::with_capacity(slo_ids.len());
        for slo_id in slo_ids {
            let added = match Uuid::parse_str(&slo_id) {
                Ok(id) => self.add_missing_tiers(id, true).await,
                Err(_) => Err(DbError::NotFound(SLO_NOT_FOUND.to_string())),
            };
            results.push(self.bulk_result(&slo_id, added));
        }
        results
    }

    /// What a bulk add says of one SLO (`sloBulkRecommendedPolicyResultToJSON`).
    fn bulk_result(&self, slo_id: &str, added: Result<AddedPolicy, DbError>) -> Value {
        let (status, tiers, message) = match added {
            Ok(added) if !added.tiers.is_empty() => ("Added", added.tiers_json(), None),
            Ok(added) if added.state == SloRecommendedPolicyState::OwnPolicy => {
                ("OwnPolicy", Vec::new(), None)
            }
            Ok(_) => ("NothingMissing", Vec::new(), None),
            Err(error) => {
                let (status, message) = self.0.why_not_added(slo_id, &error, false);
                (status, Vec::new(), Some(message))
            }
        };
        json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": tiers,
            "message": message,
        })
    }
}

/// `POST /service-level-objective-error-budget-policy-tier/recommended-policy/add`: adds the
/// tiers the SLO is missing, and answers with what it added. Asking again adds nothing.
pub(super) async fn add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let adder = PolicyAdder(Adder::begin(&RECOMMENDED_POLICY, state, &headers).await?);
    let slo_id = read_slo_id(&body)?;
    let added = to_its_end(async move { adder.add_missing_tiers(slo_id, false).await })
        .await
        .and_then(|added| added)
        .map(|added| json!({ "tiers": added.tiers_json() }));
    Ok(answer(added, request_id_of(&headers)))
}

/// `POST /service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add`: the
/// same for many SLOs, each answered in the order named. An SLO with a policy of its own is left
/// as it is.
pub(super) async fn bulk_add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let adder = PolicyAdder(Adder::begin(&RECOMMENDED_POLICY, state, &headers).await?);
    let slo_ids = read_bulk_slo_ids(&body)?;
    let results = to_its_end(async move { adder.add_to_many(slo_ids).await })
        .await
        .map(|results| json!({ "results": results }));
    Ok(answer(results, request_id_of(&headers)))
}
