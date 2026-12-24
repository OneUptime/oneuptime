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
//!   nothing left to add.
//! - All or nothing: when a tier cannot be created, the ones this request created before it are
//!   deleted again. Half a policy lacks its last tier, the one that freezes deployments.

use super::routes::{
    read_bulk_slo_ids, POLICY_TIER_TABLE, SLO_RECOMMENDED_POLICY_CREATE_REFUSAL, SLO_TABLE,
};
use super::{
    is_slo_recommended_policy_offered, recommended_policy_tier_to_json,
    slo_recommended_policy_standing, RecommendedPolicyTier, SloRecommendedPolicyStanding,
    SloRecommendedPolicyState,
};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::pg_store;
use crate::security_data_hooks::common::{id_of, object, select, table};
use crate::served_route::answer;
use crate::service_map_details::request_id_of;
use crate::state::{PlatformDomainState, SloErrorBudgetPolicyTierRecord};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    PlatformError, RequestHeaders,
};
use axum::extract::State;
use axum::response::Response;
use axum::Json;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, DbError, DeleteBy, InteractionProps, PgService};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What the lock held for each SLO is for, under Node's name.
const LOCK_NAMESPACE: &str =
    "ServiceLevelObjectiveErrorBudgetPolicyTierService.addMissingRecommendedTiers";

/// How long that lock lasts, and how long a second request waits for it: adding three tiers
/// takes well under a second.
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// What a caller is told of an SLO they may not read, and of one there is none of.
const SLO_NOT_FOUND: &str = "Service Level Objective not found.";

/// What a bulk add says of an SLO whose add failed for a reason that is not OneUptime's own
/// sentence (`SLO_BULK_POLICY_ADD_FAILED_MESSAGE`).
const BULK_ADD_FAILED: &str = "The recommended policy could not be added to this SLO, so nothing was added. Adding it again adds what is missing.";

/// The SLO a request names (`readServiceLevelObjectiveId`).
pub(super) fn read_slo_id(body: &Value) -> Result<Uuid, PlatformError> {
    body.get("serviceLevelObjectiveId")
        .and_then(Value::as_str)
        .and_then(|id| pg_store::id_of(id.trim()))
        .ok_or_else(|| PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "serviceLevelObjectiveId must be the ID of a Service Level Objective."
                .to_string(),
        })
}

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
struct PolicyAdder {
    state: Arc<PlatformDomainState>,
    props: InteractionProps,
    project_id: String,
}

impl PolicyAdder {
    /// The caller, once SLOs are switched on and they may create tiers: refused before anything
    /// is read, and asked again by each create.
    async fn begin(
        state: Arc<PlatformDomainState>,
        headers: &RequestHeaders,
    ) -> Result<Self, PlatformError> {
        headers.caller()?;
        state.assert_product_is_on(ProductKey::Slos).await?;
        let (principal, project_id) = assert_authenticated_project_principal(headers)?;
        assert_can_write(&principal)?;
        assert_table_permission(
            &principal,
            POLICY_TIER_TABLE,
            DatabaseRequestType::Create,
            SLO_RECOMMENDED_POLICY_CREATE_REFUSAL,
        )?;
        Ok(Self {
            state,
            props: headers.props()?.clone(),
            project_id,
        })
    }

    /// The database's service, with every table's hooks; `None` for a store without PostgreSQL.
    fn service(&self) -> Option<Arc<PgService>> {
        let pool = self.state.store.pg_pool()?;
        Some(
            self.state
                .hooked_service
                .clone()
                .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &self.state))),
        )
    }

    /// Adds the recommended tiers the SLO is missing, and only those. With `only_when_offered`
    /// an SLO that has a policy of its own is left as it is, which is decided from the tiers it
    /// has once the lock is held.
    async fn add_missing_tiers(
        &self,
        slo_id: Uuid,
        only_when_offered: bool,
    ) -> Result<AddedPolicy, DbError> {
        let locks = Semaphore::from_backend(self.state.workspace_cache.as_valkey());
        let lock = LockRequest {
            lock_timeout: Some(LOCK_TIMEOUT),
            acquire_timeout: Some(LOCK_TIMEOUT),
            ..LockRequest::new(LOCK_NAMESPACE, slo_id.to_string())
        };
        // The request goes on without the lock: the database refuses a second tier at a
        // threshold of the same SLO.
        let held = match locks.lock(lock).await {
            Ok(held) => Some(held),
            Err(error) => {
                tracing::error!(
                    project_id = %self.project_id,
                    %slo_id,
                    %error,
                    "could not take the lock for adding the recommended error budget policy; adding it without one"
                );
                None
            }
        };
        let added = self.add_in_turn(slo_id, only_when_offered).await;
        if let Some(held) = &held {
            if let Err(error) = locks.release(held).await {
                // It runs out on its own.
                tracing::error!(
                    project_id = %self.project_id,
                    %slo_id,
                    %error,
                    "could not release the lock for adding the recommended error budget policy"
                );
            }
        }
        added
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
        let id = slo_id.to_string();
        let is_found = match self.service() {
            Some(service) => {
                let query = object([("_id", json!(id)), ("projectId", json!(self.project_id))]);
                let found = service
                    .find_by(
                        table(SLO_TABLE)?,
                        query,
                        Some(&select(&["_id"])),
                        None,
                        0,
                        1,
                        &self.props,
                        false,
                    )
                    .await?;
                !found.rows.is_empty()
            }
            None => self
                .state
                .store
                .get_slo(&self.project_id, &id)
                .await
                .map_err(store_failure)?
                .is_some(),
        };
        if !is_found {
            return Err(DbError::NotFound(SLO_NOT_FOUND.to_string()));
        }
        let existing = self
            .state
            .store
            .list_policy_tiers(&id)
            .await
            .map_err(store_failure)?;
        Ok(slo_recommended_policy_standing(&existing))
    }

    /// Creates `tier` as the caller, with every output left off, and gives back its id.
    async fn create_tier(
        &self,
        slo_id: Uuid,
        tier: &RecommendedPolicyTier,
    ) -> Result<Option<String>, DbError> {
        let Some(service) = self.service() else {
            let record = SloErrorBudgetPolicyTierRecord {
                id: Uuid::new_v4().to_string(),
                slo_id: slo_id.to_string(),
                project_id: self.project_id.clone(),
                name: tier.name.clone(),
                threshold_percentage: tier.threshold_percentage,
                what_we_do: tier.what_we_do.clone(),
                freezes_deployments: tier.freezes_deployments,
            };
            let id = record.id.clone();
            let kept = self.state.store.add_policy_tiers(vec![record]).await;
            return kept.map(|()| Some(id)).map_err(store_failure);
        };
        let data = object([
            ("projectId", json!(self.project_id)),
            ("serviceLevelObjectiveId", json!(slo_id.to_string())),
            ("name", json!(tier.name)),
            ("thresholdPercentage", json!(tier.threshold_percentage)),
            ("whatWeDo", json!(tier.what_we_do)),
            ("freezesDeployments", json!(tier.freezes_deployments)),
            ("isEnabled", json!(true)),
        ]);
        let created = service
            .create(table(POLICY_TIER_TABLE)?, data, &self.props, Vec::new())
            .await?;
        Ok(id_of(&created.record, "_id"))
    }

    /// Deletes the tiers a request added before one of its creates failed: by the ids its own
    /// creates gave back, never a tier somebody else added meanwhile. It is done as OneUptime,
    /// with the delete's hooks, for whoever may add tiers need not be allowed to delete them. A
    /// failure is logged: what the caller is told is why the create was refused.
    async fn delete_tiers(&self, slo_id: Uuid, added: &AddedPolicy) {
        let Some(service) = self.service() else {
            return;
        };
        for tier_id in added.tiers.iter().filter_map(|(_, id)| id.as_deref()) {
            let mut delete_by = DeleteBy::new(
                object([
                    ("_id", json!(tier_id)),
                    ("projectId", json!(self.project_id)),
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
                    project_id = %self.project_id,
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
                let (status, message) = self.why_not_added(slo_id, &error);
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

    /// `Refused` when the caller may not add to the SLO, else `Failed`, with the reason in
    /// OneUptime's own words (`isSloBulkRefusal`, `getSloBulkErrorMessage`): a failure of the
    /// database is logged, not told.
    fn why_not_added(&self, slo_id: &str, error: &DbError) -> (&'static str, String) {
        if matches!(
            error,
            DbError::NotFound(_)
                | DbError::NotAuthorized(_)
                | DbError::NotAuthenticated(_)
                | DbError::Forbidden(_)
                | DbError::PaymentRequired(_)
        ) {
            return ("Refused", error.to_string());
        }
        tracing::error!(
            project_id = %self.project_id,
            %slo_id,
            %error,
            "could not add the recommended error budget policy to an SLO"
        );
        let message = match error {
            DbError::Database(_) => BULK_ADD_FAILED.to_string(),
            explained => explained.to_string(),
        };
        ("Failed", message)
    }
}

/// What a store without PostgreSQL failed with.
fn store_failure(error: PlatformError) -> DbError {
    DbError::ServiceUnavailable(error.to_string())
}

/// Runs `work` to its end even when the request that asked for it goes away, as Node's routes
/// ran: an SLO is not left with half a policy, nor its lock with nobody to give it back.
async fn to_its_end<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T, DbError> {
    ou_runtime::requests::spawn(work).await.map_err(|stopped| {
        DbError::Database(format!(
            "adding the recommended error budget policy stopped: {stopped}"
        ))
    })
}

/// `POST /service-level-objective-error-budget-policy-tier/recommended-policy/add`: adds the
/// tiers the SLO is missing, and answers with what it added. Asking again adds nothing.
pub(super) async fn add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let adder = PolicyAdder::begin(state, &headers).await?;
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
    let adder = PolicyAdder::begin(state, &headers).await?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let results = to_its_end(async move { adder.add_to_many(slo_ids).await })
        .await
        .map(|results| json!({ "results": results }));
    Ok(answer(results, request_id_of(&headers)))
}
