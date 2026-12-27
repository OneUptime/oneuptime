//! Plan changes, marketplace plan changes, and trial extension routes.

use super::*;
use crate::projects_served_again;
use crate::state::{CoreDomainState, ProjectRecord};
use crate::{
    assert_credential_can_write, assert_credentials_present, assert_master_admin, authenticate,
    holds_any_of, parse_json_object, parse_uuid, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use ou_billing::{
    BillingError, BillingProvider, ChangePlanRequest, ExtendTrialRequest, ProductType,
    ServerMeteredPlan,
};
use ou_db_pg::owed_notices::{change_owing, OwedNotice};
use ou_db_pg::PlanType;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Reads one subscription's status from the payment provider after a plan change, logging and
/// returning `None` on failure so an unread status leaves the existing column untouched
/// (Node's `ProjectService.findSubscriptionStatus`, `#15578`).
async fn find_subscription_status(
    provider: &dyn BillingProvider,
    subscription_id: &str,
) -> Option<String> {
    match provider.get_subscription_status(subscription_id).await {
        Ok(status) => Some(status.as_str().to_string()),
        Err(err) => {
            tracing::error!(
                subscription_id,
                error = %err,
                "Failed to read subscription status from payment provider after plan change"
            );
            None
        }
    }
}

/// Optional `endTrialAt` parsed from request `data`:
/// - absent -> `Ok(None)` (caller omitted `endTrialAt`; carry over project's existing trial)
/// - `null` -> `Ok(Some(None))` (caller explicitly cleared the trial)
/// - RFC 3339 date string -> `Ok(Some(Some(dt)))`
fn parse_optional_end_trial_at(
    data: &Map<String, Value>,
) -> Result<Option<Option<DateTime<Utc>>>, DomainError> {
    let Some(raw) = data.get("endTrialAt") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(None));
    }
    let text = raw
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    let parsed = DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    Ok(Some(Some(parsed)))
}

fn lookup_target_plan<'a>(
    state: &'a CoreDomainState,
    payment_provider_plan_id: &str,
) -> Result<(&'a ou_billing::SubscriptionPlan, PlanType, bool), DomainError> {
    let Some(target_plan) = state.subscription_plans.by_id(payment_provider_plan_id) else {
        let names: Vec<&str> = state
            .subscription_plans
            .plans()
            .iter()
            .map(|p| p.name())
            .collect();
        let listed = if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        };
        return Err(DomainError::BadData(format!(
            "That plan is not one this server offers, so nothing was changed or charged. Choose one of these plans: {listed}."
        )));
    };
    let new_plan_type = PlanType::parse(target_plan.name())
        .ok_or_else(|| DomainError::BadData(format!("Unknown plan '{}'.", target_plan.name())))?;
    let is_yearly = state
        .subscription_plans
        .is_yearly_plan(payment_provider_plan_id);
    Ok((target_plan, new_plan_type, is_yearly))
}

/// What people are owed for `change`, to be written down with it.
fn owed_for(state: &CoreDomainState, change: &PlanChanged) -> Option<OwedNotice> {
    let hooks = state.project_billing_hooks.as_ref()?;
    hooks.owed_for(change)
}

async fn change_marketplace_project_plan(
    state: &CoreDomainState,
    mut project: ProjectRecord,
    pid: Uuid,
    project_id: &str,
    from_plan_id: Option<String>,
    payment_provider_plan_id: &str,
    marketplace: &str,
) -> Result<(), DomainError> {
    let (_target_plan, new_plan_type, is_yearly) =
        lookup_target_plan(state, payment_provider_plan_id)?;
    if project.payment_provider_plan_id.as_deref() == Some(payment_provider_plan_id)
        || (project.plan == PlanType::Free && new_plan_type == PlanType::Free)
    {
        return Err(DomainError::BadData(
            "This project is already on that plan.".to_string(),
        ));
    }
    let marketplace_seats = u64::try_from(
        project
            .payment_provider_subscription_seats
            .unwrap_or(1)
            .max(1),
    )
    .unwrap_or(1);
    let change = PlanChanged {
        project_id: pid,
        from_plan_id,
        to_plan_id: payment_provider_plan_id.to_string(),
        subscription_ids_pending_cancellation: Vec::new(),
    };
    if let Some(pool) = state.store.pg_pool() {
        let update = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderPlanId" = $2,
                   "planName" = $3,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(payment_provider_plan_id)
        .bind(new_plan_type.as_str());
        change_owing(pool, update, owed_for(state, &change).as_ref())
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project.payment_provider_plan_id = Some(payment_provider_plan_id.to_string());
        project.plan = new_plan_type;
        project.is_yearly = is_yearly;
        state.store.upsert_project(project).await?;
    }
    state.auth.forget_current_plan(project_id).await;
    if let Some(pool) = state.store.pg_pool() {
        state
            .saas_analytics
            .on_plan_changed(
                pool,
                &state.subscription_plans,
                pid,
                change.from_plan_id.as_deref(),
                payment_provider_plan_id,
                marketplace_seats,
            )
            .await;
    }
    // What every plan change tells people, then the marketplace billing in the Enterprise
    // Edition hears of it (Node's `changeMarketplaceBilledPlan`): on Vercel the resource's
    // plan follows.
    if let Some(hooks) = &state.project_billing_hooks {
        hooks.after_plan_change(&change).await;
        hooks
            .after_marketplace_plan_change(pid, marketplace, payment_provider_plan_id)
            .await;
    }
    Ok(())
}

/// Stored seats when positive, else the project's unique team member count (Node's
/// `ProjectService.changePlan`, `#15578`).
async fn resolve_project_subscription_seats(
    state: &CoreDomainState,
    project: &ProjectRecord,
    pid: Uuid,
    project_id: &str,
) -> Result<u64, DomainError> {
    match project.payment_provider_subscription_seats {
        Some(stored) if stored > 0 => Ok(u64::try_from(stored).unwrap_or(0)),
        _ => {
            if let Some(pool) = state.store.pg_pool() {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(DISTINCT "userId")::bigint
                       FROM "TeamMember"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_one(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
                Ok(u64::try_from(count.max(0)).unwrap_or(0))
            } else {
                let members = state.store.list_team_members_in_project(project_id).await?;
                let distinct: HashSet<String> = members
                    .into_iter()
                    .filter_map(|m| m.user_id.map(|u| u.to_ascii_lowercase()))
                    .collect();
                Ok(u64::try_from(distinct.len()).unwrap_or(0))
            }
        }
    }
}

struct PersistedPlanChange<'a> {
    pid: Uuid,
    project_id: &'a str,
    from_plan_id: Option<String>,
    payment_provider_plan_id: &'a str,
    new_plan_type: PlanType,
    is_yearly: bool,
    next_sub_id: String,
    next_metered_sub_id: String,
    seats: u64,
    subscription_state: Option<String>,
    metered_subscription_state: Option<String>,
    next_trial_end_dt: Option<DateTime<Utc>>,
    pending_cancellation: Vec<String>,
}

async fn persist_plan_change_and_notify(
    state: &CoreDomainState,
    mut project: ProjectRecord,
    change: PersistedPlanChange<'_>,
) -> Result<(), DomainError> {
    let seats_i32 = i32::try_from(change.seats).unwrap_or(i32::MAX);
    let changed = PlanChanged {
        project_id: change.pid,
        from_plan_id: change.from_plan_id,
        to_plan_id: change.payment_provider_plan_id.to_string(),
        subscription_ids_pending_cancellation: change.pending_cancellation,
    };
    if let Some(pool) = state.store.pg_pool() {
        let may_serve = projects_served_again::may_serve_again(
            None,
            change.subscription_state.as_deref().map(Some),
            change.metered_subscription_state.as_deref().map(Some),
        );
        let served_before =
            projects_served_again::read_served_before(pool, &[change.pid], may_serve).await;

        let update = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderPlanId" = $2,
                   "planName" = $3,
                   "paymentProviderSubscriptionId" = $4,
                   "paymentProviderMeteredSubscriptionId" = $5,
                   "paymentProviderSubscriptionSeats" = $6,
                   "paymentProviderSubscriptionStatus" = COALESCE($7, "paymentProviderSubscriptionStatus"),
                   "paymentProviderMeteredSubscriptionStatus" = COALESCE($8, "paymentProviderMeteredSubscriptionStatus"),
                   "trialEndsAt" = COALESCE($9, "trialEndsAt"),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(change.pid)
        .bind(change.payment_provider_plan_id)
        .bind(change.new_plan_type.as_str())
        .bind(&change.next_sub_id)
        .bind(&change.next_metered_sub_id)
        .bind(seats_i32)
        .bind(change.subscription_state.as_deref())
        .bind(change.metered_subscription_state.as_deref())
        .bind(change.next_trial_end_dt);
        change_owing(pool, update, owed_for(state, &changed).as_ref())
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

        projects_served_again::resume(
            pool,
            state.cache.as_deref(),
            &[change.pid],
            served_before.as_ref(),
        )
        .await;
    } else {
        project.payment_provider_plan_id = Some(change.payment_provider_plan_id.to_string());
        project.plan = change.new_plan_type;
        project.is_yearly = change.is_yearly;
        project.payment_provider_subscription_id = Some(change.next_sub_id);
        project.payment_provider_metered_subscription_id = Some(change.next_metered_sub_id);
        project.payment_provider_subscription_seats = Some(seats_i32);
        if let Some(status) = change.subscription_state {
            project.payment_provider_subscription_status = Some(status);
        }
        if let Some(status) = change.metered_subscription_state {
            project.payment_provider_metered_subscription_status = Some(status);
        }
        if let Some(trial_end) = change.next_trial_end_dt {
            project.trial_ends_at_ms = Some(trial_end.timestamp_millis());
        }
        state.store.upsert_project(project).await?;
    }
    // The new plan applies to this server's next request (`forgetCurrentPlan`), and what a
    // plan change tells people is the Enterprise Edition's billing's to tell.
    state.auth.forget_current_plan(change.project_id).await;
    if let Some(pool) = state.store.pg_pool() {
        state
            .saas_analytics
            .on_plan_changed(
                pool,
                &state.subscription_plans,
                change.pid,
                changed.from_plan_id.as_deref(),
                change.payment_provider_plan_id,
                change.seats.max(1),
            )
            .await;
    }
    if let Some(hooks) = &state.project_billing_hooks {
        hooks.after_plan_change(&changed).await;
    }
    Ok(())
}

async fn perform_change_plan(
    state: &CoreDomainState,
    project_id: &str,
    payment_provider_plan_id: &str,
    end_trial_at: Option<Option<DateTime<Utc>>>,
    require_payment_method: bool,
) -> Result<(), DomainError> {
    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_PLAN_MESSAGE.to_string(),
        ));
    }
    let project = state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;

    // The plan it moves from, for the owners' notice of what the move stopped.
    let from_plan_id = project.payment_provider_plan_id.clone();
    let pid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;

    if let Some(marketplace) = project.billing_marketplace.clone() {
        return change_marketplace_project_plan(
            state,
            project,
            pid,
            project_id,
            from_plan_id,
            payment_provider_plan_id,
            &marketplace,
        )
        .await;
    }

    let (target_plan, new_plan_type, is_yearly) =
        lookup_target_plan(state, payment_provider_plan_id)?;
    if project.payment_provider_plan_id.as_deref() == Some(payment_provider_plan_id)
        || (project.plan == PlanType::Free && new_plan_type == PlanType::Free)
    {
        return Err(DomainError::BadData(
            "This project is already on that plan.".to_string(),
        ));
    }

    let subscription_id = project
        .payment_provider_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_SUBSCRIPTION_MESSAGE.to_string()))?;

    let metered_subscription_id = project
        .payment_provider_metered_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_USAGE_SUBSCRIPTION_MESSAGE.to_string()))?;

    let customer_id = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    if require_payment_method {
        let has_methods = provider
            .has_payment_methods(customer_id)
            .await
            .map_err(billing_error_to_domain)?;
        if !has_methods {
            return Err(DomainError::BadData(
                NO_PAYMENTS_METHODS_MESSAGE.to_string(),
            ));
        }
    }

    let seats = resolve_project_subscription_seats(state, &project, pid, project_id).await?;

    let billing_svc = state.billing_service();
    let metered_plans: Vec<Arc<dyn ServerMeteredPlan>> = ProductType::ALL
        .into_iter()
        .map(|pt| {
            Arc::new(StaticMeteredPlan {
                price: billing_svc.metered_plan(pt),
            }) as Arc<dyn ServerMeteredPlan>
        })
        .collect();
    let existing_trial_end = project
        .trial_ends_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let requested_end_trial_at: Option<DateTime<Utc>> = match end_trial_at {
        Some(explicit) => explicit,
        None => existing_trial_end,
    };

    let (next_sub_id, next_metered_sub_id, provider_trial_end, pending_cancellation) =
        match provider
            .change_plan_full(ChangePlanRequest {
                project_id,
                subscription_id,
                metered_subscription_id: Some(metered_subscription_id),
                server_metered_plans: &metered_plans,
                new_plan: target_plan,
                quantity: seats,
                is_yearly,
                end_trial_at: requested_end_trial_at,
                require_payment_method,
            })
            .await
        {
            Ok(outcome) => (
                outcome.subscription_id,
                outcome.metered_subscription_id,
                outcome.trial_ends_at,
                outcome.subscription_ids_pending_cancellation,
            ),
            Err(BillingError::NotEnabled) => {
                let current_items = provider
                    .get_subscription_items(subscription_id)
                    .await
                    .map_err(billing_error_to_domain)?;
                let updated = provider
                    .change_plan(subscription_id, &current_items, payment_provider_plan_id)
                    .await
                    .map_err(billing_error_to_domain)?;
                if seats > 1 {
                    provider
                        .change_quantity(&updated.id, seats, payment_provider_plan_id)
                        .await
                        .map_err(billing_error_to_domain)?;
                }
                let trial_end_dt = updated
                    .trial_end
                    .and_then(|secs| Utc.timestamp_opt(secs, 0).single());
                (
                    updated.id,
                    metered_subscription_id.to_string(),
                    trial_end_dt,
                    Vec::new(),
                )
            }
            Err(err) => return Err(billing_error_to_domain(err)),
        };

    // Read both subscriptions' statuses back from the payment provider (`findSubscriptionStatus`)
    // and write each column only when read (`#15578`).
    let subscription_state = find_subscription_status(provider.as_ref(), &next_sub_id).await;
    let metered_subscription_state =
        find_subscription_status(provider.as_ref(), &next_metered_sub_id).await;

    // Provider's trial end wins over the one sent; with neither, a row still claiming a future
    // trial is closed now, while a row with no trial or a past trial is left alone (`#15578`).
    let now = DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let next_trial_end_dt: Option<DateTime<Utc>> =
        if let Some(trial_end) = provider_trial_end.or(requested_end_trial_at) {
            Some(trial_end)
        } else if existing_trial_end.is_some_and(|existing| existing > now) {
            Some(now)
        } else {
            None
        };

    persist_plan_change_and_notify(
        state,
        project,
        PersistedPlanChange {
            pid,
            project_id,
            from_plan_id,
            payment_provider_plan_id,
            new_plan_type,
            is_yearly,
            next_sub_id,
            next_metered_sub_id,
            seats,
            subscription_state,
            metered_subscription_state,
            next_trial_end_dt,
            pending_cancellation,
        },
    )
    .await
}

/// `PUT /api/project/:id/change-plan` (`ProjectAPI`, #14264).
pub(crate) async fn change_plan(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    assert_credential_can_write(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_PLAN_MESSAGE.to_string(),
        ));
    }

    let tenant_matches = props
        .tenant_id
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(&project_id));
    if !tenant_matches {
        return Err(DomainError::BadData(
            PROJECT_ID_MISMATCH_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let payment_provider_plan_id = data
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Plan ID is required to change plan".to_string()))?;

    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;

    let is_master_admin = props.is_master_admin;
    let has_billing_perm = holds_any_of(
        &props,
        &project_id,
        &["ProjectOwner", "ManageProjectBilling"],
    );
    if !has_billing_perm && !is_master_admin {
        return Err(DomainError::BadData(
            "You need ProjectOwner or ManageProjectBilling permission to change project plan"
                .to_string(),
        ));
    }

    if project.billing_marketplace.is_some() {
        if state
            .subscription_plans
            .is_custom_pricing_plan(payment_provider_plan_id)
            && !is_master_admin
        {
            return Err(DomainError::BadData(
                CUSTOM_PRICING_MARKETPLACE_MESSAGE.to_string(),
            ));
        }
    } else if project
        .payment_provider_customer_id
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(DomainError::BadData(
            "Payment Provider customer not found".to_string(),
        ));
    }

    // Node's `PUT /project/:id/change-plan` never accepts a client-supplied `endTrialAt`
    // (trial extensions are strictly master-admin-only via `extend-trial` / `admin-change-plan`).
    perform_change_plan(
        &state,
        &project_id,
        payment_provider_plan_id,
        None,
        !is_master_admin,
    )
    .await?;

    Ok(Json(json!({})))
}

/// `PUT /api/project/:id/admin-change-plan` (`ProjectAPI`, #14264).
pub(crate) async fn admin_change_plan(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            "Billing is not enabled for this server".to_string(),
        ));
    }

    let data = data_object(&payload);
    let payment_provider_plan_id = data
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Plan ID is required to change plan".to_string()))?;

    let end_trial_at = parse_optional_end_trial_at(data)?;
    perform_change_plan(
        &state,
        &project_id,
        payment_provider_plan_id,
        end_trial_at,
        false,
    )
    .await?;
    Ok(Json(json!({})))
}

pub(super) struct VoidOpenInvoicesOutcome {
    pub(super) voided_invoice_ids: Vec<String>,
    pub(super) failed_to_void: Vec<Value>,
    pub(super) error: Option<String>,
}

pub(super) async fn void_open_invoices_for_trial_extension(
    state: &CoreDomainState,
    provider: &dyn BillingProvider,
    project_id: &str,
    customer_id: Option<&str>,
) -> VoidOpenInvoicesOutcome {
    let mut outcome = VoidOpenInvoicesOutcome {
        voided_invoice_ids: Vec::new(),
        failed_to_void: Vec::new(),
        error: None,
    };
    let Some(cid) = customer_id.filter(|s| !s.trim().is_empty()) else {
        return outcome;
    };
    match provider.get_invoices(cid).await {
        Ok(invoices) => {
            for inv in invoices.into_iter().filter(|i| i.status == "open") {
                match provider.void_invoice(&inv.id).await {
                    Ok(()) => {
                        if let Err(err) = state
                            .store
                            .update_billing_invoice_status(project_id, &inv.id, "void")
                            .await
                        {
                            tracing::error!(
                                project_id = %project_id,
                                invoice_id = %inv.id,
                                error = %err,
                                "Stripe voided invoice but local DB status update failed"
                            );
                            let mut entry = Map::new();
                            entry.insert("invoiceId".to_string(), json!(inv.id));
                            if let Some(num) = inv.invoice_number {
                                entry.insert("invoiceNumber".to_string(), json!(num));
                            }
                            entry.insert(
                                "error".to_string(),
                                json!(format!(
                                    "Invoice was voided at Stripe, but updating local status failed: {err}"
                                )),
                            );
                            outcome.failed_to_void.push(Value::Object(entry));
                        } else {
                            outcome.voided_invoice_ids.push(inv.id);
                        }
                    }
                    Err(err) => {
                        let mut entry = Map::new();
                        entry.insert("invoiceId".to_string(), json!(inv.id));
                        if let Some(num) = inv.invoice_number {
                            entry.insert("invoiceNumber".to_string(), json!(num));
                        }
                        entry.insert("error".to_string(), json!(err.to_string()));
                        outcome.failed_to_void.push(Value::Object(entry));
                    }
                }
            }
            if !outcome.voided_invoice_ids.is_empty() {
                forget_invoice_list_cache(state, project_id).await;
            }
        }
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                error = %err,
                "Could not read the project's open invoices to void them"
            );
            outcome.error = Some(err.to_string());
        }
    }
    outcome
}

/// `PUT /api/project/:id/extend-trial` (`ProjectAPI`, #14264).
pub(crate) async fn extend_trial(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            "Billing is not enabled for this server".to_string(),
        ));
    }

    let data = data_object(&payload);
    let trial_ends_at_raw = data.get("trialEndsAt").ok_or_else(|| {
        DomainError::BadData("Trial end date is required to extend the trial".to_string())
    })?;
    let trial_ends_at_str = trial_ends_at_raw
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    let parsed_end = DateTime::parse_from_rfc3339(trial_ends_at_str)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| DomainError::BadData("Trial end date is not a valid date".to_string()))?;

    let void_open_invoices = match data.get("voidOpenInvoices") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(DomainError::BadData(
                "voidOpenInvoices must be a boolean".to_string(),
            ))
        }
    };

    let now_ms = state.now_ms();
    let now_unix = now_ms / 1_000;
    let now_dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let target_ms = parsed_end.timestamp_millis();
    if target_ms <= now_ms {
        return Err(DomainError::BadData(
            "Trial end date must be in the future".to_string(),
        ));
    }

    let mut project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let subscription_id = project
        .payment_provider_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_SUBSCRIPTION_MESSAGE.to_string()))?
        .to_string();

    let metered_subscription_id = project
        .payment_provider_metered_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_USAGE_SUBSCRIPTION_MESSAGE.to_string()))?
        .to_string();

    let (new_trial_end_dt, used_exact_date_api) = match provider
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: &subscription_id,
            metered_subscription_id: Some(&metered_subscription_id),
            trial_ends_at: parsed_end,
            now: now_dt,
        })
        .await
    {
        Ok(()) => (parsed_end, true),
        Err(BillingError::NotEnabled) => {
            let delta_secs = (target_ms - now_ms + 999) / 1_000;
            let trial_days =
                u32::try_from(((delta_secs + 86_399) / 86_400).max(1)).unwrap_or(u32::MAX);
            let new_trial_end_unix = provider
                .extend_trial(&subscription_id, trial_days, now_unix)
                .await
                .map_err(billing_error_to_domain)?;
            provider
                .extend_trial(&metered_subscription_id, trial_days, now_unix)
                .await
                .map_err(billing_error_to_domain)?;
            let dt = Utc
                .timestamp_opt(new_trial_end_unix, 0)
                .single()
                .unwrap_or(parsed_end);
            (dt, false)
        }
        Err(err) => return Err(billing_error_to_domain(err)),
    };

    let customer_id = project.payment_provider_customer_id.clone();
    let previous_trial_ends_at = project
        .trial_ends_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "none".to_string());

    let void_outcome = if void_open_invoices {
        void_open_invoices_for_trial_extension(
            &state,
            provider.as_ref(),
            &project_id,
            customer_id.as_deref(),
        )
        .await
    } else {
        VoidOpenInvoicesOutcome {
            voided_invoice_ids: Vec::new(),
            failed_to_void: Vec::new(),
            error: None,
        }
    };

    let (subscription_status, metered_subscription_status) = if used_exact_date_api {
        let sub = find_subscription_status(provider.as_ref(), &subscription_id)
            .await
            .unwrap_or_else(|| "trialing".to_string());
        let metered = find_subscription_status(provider.as_ref(), &metered_subscription_id)
            .await
            .unwrap_or_else(|| "trialing".to_string());
        (sub, metered)
    } else {
        ("trialing".to_string(), "trialing".to_string())
    };

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let may_serve = projects_served_again::may_serve_again(
            None,
            Some(Some(subscription_status.as_str())),
            Some(Some(metered_subscription_status.as_str())),
        );
        let served_before =
            projects_served_again::read_served_before(pool, &[pid], may_serve).await;

        sqlx::query(
            r#"UPDATE "Project"
               SET "trialEndsAt" = $2,
                   "paymentProviderSubscriptionStatus" = $3,
                   "paymentProviderMeteredSubscriptionStatus" = $4,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(new_trial_end_dt)
        .bind(&subscription_status)
        .bind(&metered_subscription_status)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        projects_served_again::resume(pool, state.cache.as_deref(), &[pid], served_before.as_ref())
            .await;
    } else {
        project.trial_ends_at_ms = Some(new_trial_end_dt.timestamp_millis());
        project.payment_provider_subscription_status = Some(subscription_status);
        project.payment_provider_metered_subscription_status = Some(metered_subscription_status);
        state.store.upsert_project(project).await?;
    }

    state.auth.forget_current_plan(&project_id).await;

    tracing::info!(
        project_id = %project_id,
        previous_trial_ends_at = %previous_trial_ends_at,
        trial_ends_at = %new_trial_end_dt.to_rfc3339_opts(SecondsFormat::Millis, true),
        extended_by_user_id = props.user_id.map(|u| u.to_string()).as_deref().unwrap_or("unknown"),
        void_open_invoices,
        voided_count = void_outcome.voided_invoice_ids.len(),
        failed_count = void_outcome.failed_to_void.len(),
        "Trial extended by master admin"
    );

    let mut answer = Map::new();
    answer.insert(
        "voidedInvoiceIds".to_string(),
        json!(void_outcome.voided_invoice_ids),
    );
    answer.insert(
        "failedToVoidInvoices".to_string(),
        json!(void_outcome.failed_to_void),
    );
    if let Some(err) = void_outcome.error {
        answer.insert("voidOpenInvoicesError".to_string(), json!(err));
    }
    Ok(Json(Value::Object(answer)))
}
