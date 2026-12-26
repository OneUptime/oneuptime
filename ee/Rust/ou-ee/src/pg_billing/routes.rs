//! Notification/AI balance recharge service and PostgreSQL-backed `/api/billing/*` HTTP router.

use super::balance_recharges::BalanceRecharges;
use super::pay_by_card::{customer_after_a_purchase, pg_pay_by_card};
use super::store_core::pg_billing_err;
use super::*;
use crate::billing::{
    verify_stripe_webhook_signature, BillingError, BillingProvider, BillingSettings, InvoiceCharge,
    InvoiceEmailOptions, MarketplaceBalanceRecharge, MarketplaceBalanceType, ResellerCouponRequest,
    StripeInvoiceEmailDetails, StripeWebhookEvent, SubscriptionPlans, NO_PAYMENT_METHODS_MESSAGE,
    PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS,
};
use crate::caller::{thrown, thrown_error, unexplained, with_callers, Caller, EeAuth, Session};
use crate::server::or_logged;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use ou_auth::crypto_tokens::{
    DecodeOptions, JsonWebToken, JsonWebTokenPurpose, ResellerClaims, TokenSigningKey,
};
use ou_base_api::session_token::is_valid_email;
use ou_billing::{payment_not_completed_message, BalanceRecharged};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_runtime::app_metrics::access::{count_billing_webhook, BillingWebhookOutcome};
use ou_runtime::requests::failed_because;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Why a request fails on a server that bills and has nothing to bill with.
const NO_PROVIDER: &str = "billing has no payment provider";

// ============================================================================
// SMS / Call Notification Balance Recharge Service (#13892)
// ============================================================================

/// Parameters for [`PgNotificationRechargeService::recharge_balance`].
#[derive(Debug, Clone, Copy)]
pub struct NotificationRechargeRequest {
    /// Project being recharged.
    pub project_id: Uuid,
    /// Amount in USD (`20.0..=1000.0`).
    pub amount_in_usd: f64,
    /// `true` for Auto Recharge, `false` for manual recharge.
    pub is_automatic: bool,
    /// Whether to email project owners confirming the recharge.
    pub send_owner_confirmation_email: bool,
}

/// PostgreSQL + Semaphore + BillingProvider SMS/Call balance recharge service
/// (`NotificationService.rechargeBalance` / `chargeAndCredit`).
#[derive(Clone)]
pub struct PgNotificationRechargeService {
    store: Arc<PgBillingStore>,
    semaphore: Arc<Semaphore>,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
    lock_acquire_timeout: Duration,
}

impl fmt::Debug for PgNotificationRechargeService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgNotificationRechargeService")
            .field("has_mailer", &self.mailer.is_some())
            .finish_non_exhaustive()
    }
}

impl PgNotificationRechargeService {
    /// Creates a new [`PgNotificationRechargeService`].
    pub fn new(
        store: Arc<PgBillingStore>,
        semaphore: Arc<Semaphore>,
        mailer: Option<Arc<dyn BillingMailer>>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            store,
            semaphore,
            mailer,
            dashboard_url: dashboard_url.into(),
            lock_acquire_timeout: Duration::from_secs(15),
        }
    }

    /// Overrides how long recharge waits for the per-project distributed lock.
    pub fn with_lock_acquire_timeout(mut self, timeout: Duration) -> Self {
        self.lock_acquire_timeout = timeout;
        self
    }

    /// Charges the project's cloud marketplace or Stripe card under a distributed lock,
    /// atomically increments `"Project"."smsOrCallCurrentBalanceInUSDCents"`, optionally
    /// sends owner confirmation emails, and returns the updated balance in USD cents.
    pub async fn recharge_balance(
        &self,
        req: NotificationRechargeRequest,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
    ) -> Result<i64, BillingError> {
        if !is_billing_enabled {
            return Err(BillingError::BadData("Billing is not enabled".to_string()));
        }
        if !req.amount_in_usd.is_finite()
            || !(MIN_NOTIFICATION_RECHARGE_USD..=MAX_NOTIFICATION_RECHARGE_USD)
                .contains(&req.amount_in_usd)
        {
            return Err(BillingError::BadData(
                "Amount should be between $20 and $1000.".to_string(),
            ));
        }
        let Some(provider) = provider else {
            return Err(BillingError::NotEnabled);
        };

        let held = self
            .semaphore
            .lock(LockRequest {
                namespace: NOTIFICATION_RECHARGE_LOCK_NAMESPACE.to_string(),
                key: req.project_id.to_string(),
                lock_timeout: Some(Duration::from_secs(30)),
                acquire_timeout: Some(self.lock_acquire_timeout),
                ..LockRequest::default()
            })
            .await
            .map_err(|e| BillingError::ServiceUnavailable(e.to_string()))?;

        let result = self.charge_and_credit(req, provider).await;
        let _ = self.semaphore.release(&held).await;
        result
    }

    async fn charge_and_credit(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        type RechargeProjectRow = (
            String,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<String>,
        );
        let row: Option<RechargeProjectRow> = sqlx::query_as(
            r#"SELECT name, "paymentProviderCustomerId", "billingMarketplace",
                      "sendInvoicesByEmail", "financeAccountingEmail"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(req.project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;

        let Some((project_name, customer_id, billing_marketplace, send_invoices, finance_email)) =
            row
        else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };

        let recharged = if billing_marketplace.is_some() {
            let pid_str = req.project_id.to_string();
            provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: &pid_str,
                    balance_type: MarketplaceBalanceType::SmsOrCall,
                    amount_in_usd: req.amount_in_usd,
                    is_automatic: req.is_automatic,
                })
                .await?
        } else {
            let Some(cid) = customer_id.filter(|s| !s.is_empty()) else {
                return Err(BillingError::BadData(
                    "Payment Provider customer not found".to_string(),
                ));
            };
            if !provider.has_payment_methods(&cid).await? {
                return Err(BillingError::BadData(
                    NO_PAYMENT_METHODS_MESSAGE.to_string(),
                ));
            }
            let finance_emails = finance_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default();
            let finance_email_refs: Vec<&str> = finance_emails.iter().map(String::as_str).collect();
            let pid_str = req.project_id.to_string();
            provider
                .generate_invoice_and_charge_customer_with_email(
                    InvoiceCharge {
                        customer_id: &cid,
                        item_text: "SMS and Call Balance Recharge",
                        amount_in_usd: req.amount_in_usd,
                    },
                    Some(InvoiceEmailOptions {
                        send_invoice_by_email: send_invoices.unwrap_or(false),
                        recipient_emails: &finance_email_refs,
                        project_id: Some(&pid_str),
                    }),
                )
                .await
                .map_err(|err| match err {
                    BillingError::StripeApi { message, .. } => {
                        BillingError::BadData(payment_not_completed_message(&message))
                    }
                    other => other,
                })?;
            BalanceRecharged::Charged
        };

        let new_balance_cents = match recharged {
            BalanceRecharged::Credited {
                balance_in_cents, ..
            } => balance_in_cents,
            BalanceRecharged::Charged => {
                let added_cents = (req.amount_in_usd * 100.0).round() as i64;
                let new_balance_row = sqlx::query(
                    r#"UPDATE "Project"
                       SET "smsOrCallCurrentBalanceInUSDCents" = COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) + $2,
                           "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL
                       RETURNING "smsOrCallCurrentBalanceInUSDCents"::bigint AS balance"#,
                )
                .bind(req.project_id)
                .bind(added_cents)
                .fetch_one(&self.store.pool)
                .await
                .map_err(pg_billing_err)?;
                new_balance_row.get("balance")
            }
        };

        if req.send_owner_confirmation_email {
            if let Some(mailer) = self.mailer.as_deref() {
                let owners = self
                    .store
                    .find_project_owners(req.project_id)
                    .await
                    .unwrap_or_default();
                let trimmed_base = self.dashboard_url.trim_end_matches('/');
                let subject =
                    format!("SMS and Call balance recharged for project - {project_name}");
                for (_owner_id, email) in owners {
                    let mut vars = Map::new();
                    vars.insert("title".to_string(), Value::String(subject.clone()));
                    vars.insert(
                        "message".to_string(),
                        Value::String(format!(
                            "Your SMS and Call balance for project {project_name} was recharged by ${:.2}. Current balance: ${:.2}.",
                            req.amount_in_usd,
                            new_balance_cents as f64 / 100.0
                        )),
                    );
                    vars.insert(
                        "dashboardLink".to_string(),
                        Value::String(format!(
                            "{trimmed_base}/dashboard/{}/settings/notification-settings",
                            req.project_id
                        )),
                    );
                    let sent = mailer
                        .send_template(
                            &email,
                            &subject,
                            "SimpleMessage.hbs",
                            vars,
                            Some(req.project_id),
                        )
                        .await;
                    let project_id = req.project_id;
                    or_logged(sent, format_args!("The balance of project {project_id} was recharged, and one of its owners could not be told"));
                }
            }
        }

        Ok(new_balance_cents)
    }
}

// ============================================================================
// PostgreSQL-backed `/api/billing/*` and Custom Billing POST Router (#14239)
// ============================================================================

/// Shared PostgreSQL-backed state for the billing routes mounted under `/api`.
pub struct PgBillingApiState {
    /// Whether SaaS billing is enabled (`BILLING_ENABLED=true`).
    pub is_billing_enabled: bool,
    /// Stripe webhook signing secret (`BILLING_WEBHOOK_SECRET`).
    pub webhook_secret: String,
    /// Stripe / Enterprise billing provider (optional when client initialization failed).
    pub provider: Option<Arc<dyn BillingProvider>>,
    /// PostgreSQL billing store.
    pub store: Arc<PgBillingStore>,
    /// Shared Valkey/local cache backend for `billing-admission` and `billing-invoice-list-read`.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Distributed mutex backend matching Node's `Semaphore`.
    pub semaphore: Arc<Semaphore>,
    /// Configured subscription plans from `SUBSCRIPTION_PLAN_*`.
    pub plans: SubscriptionPlans,
    /// Stripe environment and metered price settings (`IS_TEST_ENVIRONMENT`, `WATCHED_TABLE_STRIPE_PRICE_ID`).
    pub billing_settings: BillingSettings,
    /// Transactional billing mailer (`Invoice.hbs`).
    pub mailer: Option<Arc<dyn BillingMailer>>,
    /// Background marketing event sink (`BillingMarketingEvents`).
    pub marketing_events: Arc<dyn MarketingEventSink>,
    /// Base dashboard URL for invoice/billing links.
    pub dashboard_url: String,
    /// Signing key verifying `JsonWebTokenPurpose::Reseller` bearer tokens
    /// issued by `POST /identity/reseller/auth/:resellerId`.
    pub token_signing_key: TokenSigningKey,
    /// Server [`PgService`] used to delete refunded reseller projects through model hooks.
    pub pg_service: Arc<PgService>,
}

impl PgBillingApiState {
    /// Constructs a [`PgBillingApiState`] with default local semaphore, empty plans,
    /// no cache/mailer, and [`LoggingMarketingEventSink`].
    pub fn new(
        is_billing_enabled: bool,
        webhook_secret: impl Into<String>,
        provider: Option<Arc<dyn BillingProvider>>,
        store: Arc<PgBillingStore>,
    ) -> Self {
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(store.pool.clone(), None)),
            PgServiceConfig::without_key(),
        ));
        Self {
            is_billing_enabled,
            webhook_secret: webhook_secret.into(),
            provider,
            store,
            cache: None,
            semaphore: Arc::new(Semaphore::in_process()),
            plans: SubscriptionPlans::default(),
            billing_settings: BillingSettings::default(),
            mailer: None,
            marketing_events: Arc::new(LoggingMarketingEventSink),
            dashboard_url: String::new(),
            token_signing_key: TokenSigningKey::from_encryption_secret(None),
            pg_service,
        }
    }

    /// Attaches the server [`PgService`] (with registered model hooks) for project lifecycle mutations.
    pub fn with_pg_service(mut self, pg_service: Arc<PgService>) -> Self {
        self.pg_service = pg_service;
        self
    }

    /// Attaches a shared cache backend (`ValkeyCacheBackend` or `LocalCacheBackend`).
    pub fn with_cache(mut self, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        self.cache = cache;
        self
    }

    /// Attaches a [`Semaphore`] mutex backend.
    pub fn with_semaphore(mut self, semaphore: Arc<Semaphore>) -> Self {
        self.semaphore = semaphore;
        self
    }

    /// Attaches configured [`SubscriptionPlans`].
    pub fn with_plans(mut self, plans: SubscriptionPlans) -> Self {
        self.plans = plans;
        self
    }

    /// Attaches [`BillingSettings`] (Stripe test mode & metered plan price IDs).
    pub fn with_billing_settings(mut self, billing_settings: BillingSettings) -> Self {
        self.billing_settings = billing_settings;
        self
    }

    /// Attaches a [`BillingMailer`] for `invoice.finalized` email delivery.
    pub fn with_mailer(mut self, mailer: Option<Arc<dyn BillingMailer>>) -> Self {
        self.mailer = mailer;
        self
    }

    /// Attaches a custom [`MarketingEventSink`].
    pub fn with_marketing_events(mut self, sink: Arc<dyn MarketingEventSink>) -> Self {
        self.marketing_events = sink;
        self
    }

    /// Sets the base dashboard URL used in invoice emails.
    pub fn with_dashboard_url(mut self, url: impl Into<String>) -> Self {
        self.dashboard_url = url.into();
        self
    }

    /// Sets the [`TokenSigningKey`] used to verify reseller bearer JWTs.
    pub fn with_token_signing_key(mut self, token_signing_key: TokenSigningKey) -> Self {
        self.token_signing_key = token_signing_key;
        self
    }

    fn payg(&self) -> PgPayAsYouGoService {
        PgPayAsYouGoService::new(
            Arc::clone(&self.store),
            self.cache.clone(),
            self.plans.clone(),
        )
    }
}

impl fmt::Debug for PgBillingApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgBillingApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// Builds the PostgreSQL-backed Billing router mounted under `/api`:
/// - `POST /billing-payment-methods/setup`
/// - `POST /billing-payment-methods/set-default`
/// - `POST /billing-invoices/pay`
/// - `GET /billing/pay-as-you-go-status`
/// - `GET /billing/customer-balance`
/// - `PUT /billing/pay-by-card`
/// - `POST /billing/webhook`
pub fn build_pg_billing_router(state: Arc<PgBillingApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/billing/webhook", post(pg_billing_webhook))
        .route(
            "/billing/pay-as-you-go-status",
            get(pg_pay_as_you_go_status),
        )
        .route("/billing/customer-balance", get(pg_customer_balance))
        .route("/billing/pay-by-card", put(pg_pay_by_card))
        .route(
            "/billing-payment-methods/setup",
            post(pg_payment_method_setup),
        )
        .route(
            "/billing-payment-methods/set-default",
            post(pg_payment_method_set_default),
        )
        .route("/billing-invoices/pay", post(pg_invoice_pay))
        .route(
            "/reseller-plan/action/{reseller_id}",
            post(pg_reseller_plan_action),
        )
        .with_state(state);
    with_callers(router, auth)
}

fn parse_optional_json_object(body: &Bytes) -> Map<String, Value> {
    if body.is_empty() {
        return Map::new();
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn body_contains_project_id(body: &Map<String, Value>) -> bool {
    body.get("projectId").is_some_and(|v| !v.is_null())
}

/// The answer to a request that `err` kept from its own. Of one that has no words for people it
/// gives a reference, under which the log says what it was.
pub(super) fn billing_error_response(err: BillingError, headers: &HeaderMap) -> Response {
    let (status, message) = err.node_answer();
    match message {
        Some(text) => thrown(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            text,
        ),
        None => {
            failed_because(&err);
            unexplained(headers)
        }
    }
}

/// The project a request is sent for, by the id it gives.
pub(super) fn project_of(pid_raw: Option<&str>) -> Result<Uuid, Response> {
    let id = pid_raw.and_then(|id| Uuid::parse_str(id).ok());
    id.ok_or_else(|| thrown(StatusCode::BAD_REQUEST, "Project not found"))
}

/// The project a request is sent for, and its customer at the payment provider, if it has one.
async fn load_project_customer(
    state: &PgBillingApiState,
    pid_raw: Option<&str>,
    headers: &HeaderMap,
) -> Result<(Uuid, Option<String>), Response> {
    let project_id = project_of(pid_raw)?;
    let project = match state.store.get_project_billing(project_id).await {
        Ok(Some(rec)) => rec,
        Ok(None) => return Err(thrown(StatusCode::BAD_REQUEST, "Project not found")),
        Err(err) => {
            tracing::error!(%err, "Reading project billing row failed");
            return Err(unexplained(headers));
        }
    };
    Ok((project_id, project.customer_id.filter(|s| !s.is_empty())))
}

/// The refusal of a request about cards for a project that has none to add them to.
pub(super) fn no_customer() -> Response {
    thrown(
        StatusCode::BAD_REQUEST,
        "Payment Provider customer not found",
    )
}

async fn load_project_customer_id(
    state: &PgBillingApiState,
    pid_raw: Option<&str>,
    headers: &HeaderMap,
) -> Result<(Uuid, String), Response> {
    let (project_id, customer) = load_project_customer(state, pid_raw, headers).await?;
    Ok((project_id, customer.ok_or_else(no_customer)?))
}

/// What the project's cards are charged through.
pub(super) fn provider_of(
    state: &PgBillingApiState,
    headers: &HeaderMap,
) -> Result<Arc<dyn BillingProvider>, Response> {
    state.provider.clone().ok_or_else(|| {
        failed_because(NO_PROVIDER);
        unexplained(headers)
    })
}

/// Who asks, and what for: the session behind a request to change how a project is billed, by
/// somebody who holds one of `permissions` in the project, and the request's body.
pub(super) async fn checked_billing_request(
    state: &PgBillingApiState,
    caller: &Caller,
    raw_body: &Bytes,
    permissions: &[&str],
    perm_refusal: &str,
) -> Result<(Session, Map<String, Value>), Response> {
    let session = caller.signed_in().await?;
    if !state.is_billing_enabled {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        ));
    }
    let body = parse_optional_json_object(raw_body);
    if body_contains_project_id(&body) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "projectId should not be passed in the request body. The project is resolved from the tenantid header.",
        ));
    }
    if !session.holds_any_of(permissions) && !session.is_master_admin() {
        return Err(thrown(StatusCode::BAD_REQUEST, perm_refusal));
    }
    Ok((session, body))
}

async fn prepare_billing_post_request(
    state: &PgBillingApiState,
    caller: Caller,
    headers: &HeaderMap,
    raw_body: &Bytes,
    permissions: &[&str],
    perm_refusal: &str,
) -> Result<(Uuid, String, Map<String, Value>, Arc<dyn BillingProvider>), Response> {
    let (session, body) =
        checked_billing_request(state, &caller, raw_body, permissions, perm_refusal).await?;
    let (project_id, cid) = load_project_customer_id(state, session.project_id(), headers).await?;
    Ok((project_id, cid, body, provider_of(state, headers)?))
}

/// What a card is added with. A project that a marketplace purchase paid for until it ended may
/// have no customer at the payment provider yet, and gets one here.
async fn pg_payment_method_setup(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let refusal =
        "Only Project Owners or members with Manage Billing access can add payment methods.";
    let may_add = PAYMENT_METHOD_ADD_PERMISSIONS;
    let (session, _) =
        checked_billing_request(&state, &caller, &raw_body, may_add, refusal).await?;
    let (project_id, customer) =
        load_project_customer(&state, session.project_id(), &headers).await?;
    let customer = match customer {
        Some(customer) => customer,
        None => customer_after_a_purchase(&state, &caller, &headers, project_id).await?,
    };
    let provider = provider_of(&state, &headers)?;
    let secret = provider.get_setup_intent_secret(&customer).await;
    let secret = secret.map_err(|err| billing_error_response(err, &headers))?;
    Ok((StatusCode::OK, Json(json!({ "setupIntent": secret }))).into_response())
}

async fn pg_payment_method_set_default(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let (project_id, cid, body, provider) = match prepare_billing_post_request(
        &state,
        caller,
        &headers,
        &raw_body,
        PAYMENT_METHOD_SET_DEFAULT_PERMISSIONS,
        "Only Project Owners or members with Manage Billing access can change the default payment method.",
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    let pm_id = body
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("paymentProviderPaymentMethodId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(pm_id) = pm_id else {
        return thrown(StatusCode::BAD_REQUEST, "Payment method ID not found");
    };
    if let Err(err) = provider.make_payment_method_default(&cid, pm_id).await {
        return billing_error_response(err, &headers);
    }
    state.payg().invalidate(project_id).await;
    (StatusCode::OK, Json(json!({}))).into_response()
}

fn is_pending_payment_refusal(err: &BillingError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("payment is already")
        || msg.contains("pending payment")
        || msg.contains("already being processed")
}

async fn finish_settled_invoice_payment(
    state: &PgBillingApiState,
    provider: &dyn BillingProvider,
    project_id: Uuid,
    customer_id: &str,
    invoice_id: &str,
    status: &str,
    now: DateTime<Utc>,
) {
    PgBillingStore::forget_invoice_list_read(state.cache.as_deref(), project_id).await;
    let written = sqlx::query(
        r#"UPDATE "BillingInvoice"
           SET status = $2, "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "paymentProviderInvoiceId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(status)
    .bind(invoice_id)
    .execute(&state.store.pool)
    .await;
    let after = format!("After a payment of invoice {invoice_id} of project {project_id}");
    or_logged(
        written,
        format_args!("{after}, the invoice's status could not be written"),
    );
    if let Err(err) = provider
        .sync_subscription_payment_methods_with_customer_default(customer_id)
        .await
    {
        tracing::error!("Best-effort subscription pin sync failed for {project_id}: {err}");
    }
    let read = state
        .store
        .refresh_subscription_status_with_plans(
            project_id,
            provider,
            &state.plans,
            &state.billing_settings,
            &state.semaphore,
            now,
        )
        .await;
    or_logged(
        read,
        format_args!("{after}, its subscription's status could not be brought up to date"),
    );
}

struct OpenInvoicePaymentIntent<'a> {
    state: &'a PgBillingApiState,
    provider: &'a dyn BillingProvider,
    project_id: Uuid,
    customer_id: &'a str,
    invoice_id: &'a str,
    pi_id: &'a str,
    now: DateTime<Utc>,
    require_client_secret_error: bool,
}

async fn resolve_open_invoice_payment_intent(
    req: OpenInvoicePaymentIntent<'_>,
) -> Option<Response> {
    let OpenInvoicePaymentIntent {
        state,
        provider,
        project_id,
        customer_id,
        invoice_id,
        pi_id,
        now,
        require_client_secret_error,
    } = req;
    let pi = provider.get_payment_intent(pi_id).await.ok()?;
    if pi.status == "processing" {
        finish_settled_invoice_payment(
            state,
            provider,
            project_id,
            customer_id,
            invoice_id,
            "open",
            now,
        )
        .await;
        return Some((StatusCode::OK, Json(json!({ "paymentProcessing": true }))).into_response());
    }
    if matches!(
        pi.status.as_str(),
        "requires_action" | "requires_confirmation"
    ) {
        if let Some(secret) = pi.client_secret {
            return Some((StatusCode::OK, Json(json!({ "clientSecret": secret }))).into_response());
        }
        if require_client_secret_error {
            return Some(thrown(
                StatusCode::BAD_REQUEST,
                "This payment needs to be confirmed with your bank, but the payment provider did not return the details needed to do that. Please try again later.",
            ));
        }
    }
    if pi.status == "succeeded" {
        finish_settled_invoice_payment(
            state,
            provider,
            project_id,
            customer_id,
            invoice_id,
            "paid",
            now,
        )
        .await;
        return Some((StatusCode::OK, Json(json!({ "status": "paid" }))).into_response());
    }
    None
}

async fn pg_invoice_pay(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let (project_id, cid, body, provider) = match prepare_billing_post_request(
        &state,
        caller,
        &headers,
        &raw_body,
        PROJECT_INVOICE_PAY_PERMISSIONS,
        "Only Project Owners or members with Manage Billing or Edit Invoices access can pay invoices.",
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    let invoice_id = body
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("paymentProviderInvoiceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(invoice_id) = invoice_id else {
        return thrown(StatusCode::BAD_REQUEST, "Invoice ID not found");
    };

    let existing = match provider.get_invoice(&cid, invoice_id).await {
        Ok(inv) => inv,
        Err(err) => return billing_error_response(err, &headers),
    };
    if existing.customer_id != cid {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Invoice does not belong to this project.",
        );
    }

    let now = Utc::now();
    match provider
        .pay_invoice_with_options(&cid, invoice_id, true)
        .await
    {
        Ok(paid) => {
            if paid.status == "open" {
                if let Some(pi_id) = provider
                    .get_invoice(&cid, invoice_id)
                    .await
                    .ok()
                    .and_then(|i| i.payment_intent_id)
                {
                    if let Some(resp) =
                        resolve_open_invoice_payment_intent(OpenInvoicePaymentIntent {
                            state: &state,
                            provider: provider.as_ref(),
                            project_id,
                            customer_id: &cid,
                            invoice_id,
                            pi_id: &pi_id,
                            now,
                            require_client_secret_error: false,
                        })
                        .await
                    {
                        return resp;
                    }
                }
            }
            finish_settled_invoice_payment(
                &state,
                provider.as_ref(),
                project_id,
                &cid,
                invoice_id,
                &paid.status,
                now,
            )
            .await;
            (StatusCode::OK, Json(json!({ "status": paid.status }))).into_response()
        }
        Err(payment_err) => {
            if let Ok(inv) = provider.get_invoice(&cid, invoice_id).await {
                if inv.status == "paid" {
                    finish_settled_invoice_payment(
                        &state,
                        provider.as_ref(),
                        project_id,
                        &cid,
                        invoice_id,
                        "paid",
                        now,
                    )
                    .await;
                    return (StatusCode::OK, Json(json!({ "status": "paid" }))).into_response();
                }
                if inv.status == "open" {
                    if let Some(pi_id) = inv.payment_intent_id.as_deref() {
                        if let Some(resp) =
                            resolve_open_invoice_payment_intent(OpenInvoicePaymentIntent {
                                state: &state,
                                provider: provider.as_ref(),
                                project_id,
                                customer_id: &cid,
                                invoice_id,
                                pi_id,
                                now,
                                require_client_secret_error: true,
                            })
                            .await
                        {
                            return resp;
                        }
                    }
                    if is_pending_payment_refusal(&payment_err) {
                        finish_settled_invoice_payment(
                            &state,
                            provider.as_ref(),
                            project_id,
                            &cid,
                            invoice_id,
                            "open",
                            now,
                        )
                        .await;
                        return (StatusCode::OK, Json(json!({ "paymentProcessing": true })))
                            .into_response();
                    }
                }
            }
            match payment_err {
                BillingError::StripeApi { message, .. } => thrown(
                    StatusCode::BAD_REQUEST,
                    &payment_not_completed_message(&message),
                ),
                other => billing_error_response(other, &headers),
            }
        }
    }
}

async fn pg_billing_webhook(
    State(state): State<Arc<PgBillingApiState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return (
            StatusCode::OK,
            Json(json!({ "message": "Billing is not enabled" })),
        )
            .into_response();
    }
    if state.webhook_secret.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing webhook secret is not configured",
        );
    }
    let Some(signature) = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    else {
        return thrown(StatusCode::BAD_REQUEST, "Missing Stripe signature header");
    };
    if raw_body.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Missing raw body for webhook verification",
        );
    }
    let now = Utc::now();
    let event = verify_stripe_webhook_signature(
        &raw_body,
        signature,
        &state.webhook_secret,
        now.timestamp(),
    )
    .ok()
    .and_then(|_| serde_json::from_slice::<StripeWebhookEvent>(&raw_body).ok());
    let Some(event) = event else {
        tracing::error!("A Stripe webhook was refused: not signed by Stripe, or not an event.");
        return unexplained(&headers);
    };

    let obj = &event.data["object"];
    // First of all what was paid for is added to its balance. It is added once, so Stripe may
    // send the event again when something fails here or after it.
    if event.event_type == "invoice.paid" {
        let recharges = BalanceRecharges::new(state.store.pool.clone(), state.cache.clone());
        if let Err(err) = recharges.credit_paid_invoice(obj).await {
            tracing::error!(
                "What event {} says was paid is not added to its balance yet: {err}",
                event.id
            );
            count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
            return unexplained(&headers);
        }
    }
    let webhook_customer_id = obj["customer"]
        .as_str()
        .or_else(|| event.data["previous_attributes"]["customer"].as_str());
    let project_id_for_event = match webhook_customer_id {
        Some(cid) => state
            .store
            .find_project_by_customer_id(cid)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    let raw_created = serde_json::from_slice::<Value>(&raw_body)
        .ok()
        .and_then(|v| v["created"].as_i64());

    // Report marketing events without ever failing the webhook.
    state
        .marketing_events
        .report_stripe_webhook(&event, raw_created, project_id_for_event)
        .await;

    let outcome = match event.event_type.as_str() {
        t if SUBSCRIPTION_STATUS_WEBHOOK_EVENTS.contains(&t) => {
            if let Some(provider) = state.provider.as_deref() {
                let sync_res = match state
                    .store
                    .sync_from_webhook_event(&event, provider, now)
                    .await
                {
                    Ok(res) => res,
                    Err(err) => {
                        tracing::error!("SubscriptionStatusSync DB error for {}: {err}", event.id);
                        count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                        return unexplained(&headers);
                    }
                };
                if matches!(t, "invoice.paid" | "invoice.payment_failed") {
                    if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                        tracing::error!("Applying invoice row from webhook failed: {err}");
                        count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                        return unexplained(&headers);
                    }
                }
                if sync_res.failed > 0 {
                    BillingWebhookOutcome::Error
                } else if sync_res.subscriptions_found > 0 {
                    BillingWebhookOutcome::Processed
                } else {
                    BillingWebhookOutcome::Ignored
                }
            } else {
                if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                    tracing::error!("Applying Stripe webhook event to PostgreSQL failed: {err}");
                    count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                    return unexplained(&headers);
                }
                BillingWebhookOutcome::Processed
            }
        }
        "payment_method.attached" | "payment_method.detached" => {
            if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                tracing::error!("Applying payment method webhook event failed: {err}");
                count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                return unexplained(&headers);
            }
            if let Some(cid) = webhook_customer_id {
                if let Some(provider) = state.provider.as_deref() {
                    if let Err(err) = state
                        .payg()
                        .refresh_kept_payment_method(cid, provider, now)
                        .await
                    {
                        tracing::error!("Refreshing kept payment method failed for {cid}: {err}");
                        BillingWebhookOutcome::Error
                    } else {
                        BillingWebhookOutcome::Processed
                    }
                } else {
                    if let Some(pid) = project_id_for_event {
                        state.payg().invalidate(pid).await;
                    }
                    BillingWebhookOutcome::Processed
                }
            } else {
                BillingWebhookOutcome::Ignored
            }
        }
        "invoice.finalized" => {
            // Stripe sends the event again when the invoice cannot be emailed now.
            if let Err(err) = handle_invoice_finalized_webhook(&state, &event, now).await {
                tracing::error!(
                    "The invoice of event {} is not emailed yet: {err}",
                    event.id
                );
                count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                return unexplained(&headers);
            }
            BillingWebhookOutcome::Processed
        }
        _ => {
            if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                tracing::error!("Applying Stripe webhook event to PostgreSQL failed: {err}");
                count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                return unexplained(&headers);
            }
            BillingWebhookOutcome::Processed
        }
    };
    count_billing_webhook(&event.event_type, outcome);

    (StatusCode::OK, Json(json!({ "received": true }))).into_response()
}

/// Emails the invoice of `event` to those who get the project's invoices. An error says that it
/// is not known who that is, or that none of them will be sent it.
async fn handle_invoice_finalized_webhook(
    state: &PgBillingApiState,
    event: &StripeWebhookEvent,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let obj = &event.data["object"];
    let Some(customer_id) = obj["customer"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(invoice_id) = obj["id"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let (Some(provider), Some(mailer)) = (state.provider.as_deref(), state.mailer.as_deref())
    else {
        return Ok(());
    };
    let should_send = provider
        .should_send_invoices_by_email(customer_id)
        .await
        .map_err(|err| format!("should_send_invoices_by_email failed for {customer_id}: {err}"))?;
    if !should_send {
        return Ok(());
    }

    let (project_id, finance_emails) = match state
        .store
        .find_project_finance_email_by_customer_id(customer_id)
        .await
        .map_err(|err| format!("the project of {customer_id} could not be read: {err}"))?
    {
        Some((pid, raw_email)) => (
            Some(pid),
            raw_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default(),
        ),
        None => (None, Vec::new()),
    };

    let details = StripeInvoiceEmailDetails {
        id: invoice_id.to_string(),
        number: obj["number"].as_str().map(str::to_string),
        created: obj["created"].as_i64().filter(|ts| *ts != 0),
        amount_due: obj["amount_due"].as_i64().unwrap_or(0),
        currency: obj["currency"].as_str().unwrap_or("usd").to_string(),
        invoice_pdf: obj["invoice_pdf"].as_str().map(str::to_string),
        description: obj["description"].as_str().map(str::to_string),
        customer_email: obj["customer_email"].as_str().map(str::to_string),
        customer_id: Some(customer_id.to_string()),
    };
    send_invoice_email(
        mailer,
        &details,
        &finance_emails,
        project_id,
        &state.dashboard_url,
        now,
    )
    .await
}

async fn pg_pay_as_you_go_status(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "Project ID is required");
    };
    if !session.is_project_member() && !session.is_master_admin() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You do not have access to this project",
        );
    }
    if !state.is_billing_enabled {
        return (StatusCode::OK, Json(json!({ "isAllowed": true }))).into_response();
    }
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    match state
        .payg()
        .can_use_pay_as_you_go(project_id, true, state.provider.as_deref(), Utc::now())
        .await
    {
        Ok(is_allowed) => {
            (StatusCode::OK, Json(json!({ "isAllowed": is_allowed }))).into_response()
        }
        Err(err) => {
            tracing::error!(%err, "Reading pay-as-you-go status failed");
            thrown(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read billing status",
            )
        }
    }
}

async fn pg_customer_balance(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if !state.is_billing_enabled {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        );
    }
    if !session.holds_any_of(PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS)
        && !session.is_master_admin()
    {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You need Project Owner, Manage Billing or a billing role to view the billing balance.",
        );
    }
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "findOneById.id is required");
    };
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    let customer_id = match state.store.get_project_billing(project_id).await {
        Ok(Some(rec)) => rec.customer_id,
        Ok(None) => None,
        Err(err) => {
            tracing::error!(%err, "Reading project billing row failed");
            return unexplained(&headers);
        }
    };
    let Some(cid) = customer_id else {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Payment Provider customer not found",
        );
    };
    let Some(provider) = state.provider.as_ref() else {
        failed_because(NO_PROVIDER);
        return unexplained(&headers);
    };
    match provider.get_customer_balance(&cid).await {
        Ok(balance_in_cents) => (
            StatusCode::OK,
            Json(json!({ "balance": balance_in_cents as f64 / 100.0 })),
        )
            .into_response(),
        Err(BillingError::InvalidInput(message)) => thrown(StatusCode::BAD_REQUEST, &message),
        Err(err) => {
            tracing::error!(error = %err, "Reading a project's Stripe balance failed.");
            unexplained(&headers)
        }
    }
}

impl PgNotificationRechargeService {
    /// Atomically charges and credits a project's AI credit balance under the project's
    /// distributed lock (`#14484` Finding 7).
    pub async fn recharge_ai_balance(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        let held = self
            .semaphore
            .lock(LockRequest {
                namespace: NOTIFICATION_RECHARGE_LOCK_NAMESPACE.to_string(),
                key: format!("ai-{}", req.project_id),
                lock_timeout: Some(Duration::from_secs(30)),
                acquire_timeout: Some(self.lock_acquire_timeout),
                ..LockRequest::default()
            })
            .await
            .map_err(|err| BillingError::ServiceUnavailable(err.to_string()))?;

        let result = self.recharge_ai_balance_locked(req, provider).await;
        let _ = self.semaphore.release(&held).await;
        result
    }

    async fn recharge_ai_balance_locked(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        if !req.amount_in_usd.is_finite() || req.amount_in_usd <= 0.0 {
            return Err(BillingError::BadData("Invalid recharge amount".to_string()));
        }
        type AiProjRow = (Option<String>, Option<String>, Option<bool>, Option<String>);
        let row: Option<AiProjRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "billingMarketplace",
                      "sendInvoicesByEmail", "financeAccountingEmail"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(req.project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;
        let Some((customer_id, marketplace, send_invoices, finance_email)) = row else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        let pid_str = req.project_id.to_string();
        let recharged = if marketplace.is_some() {
            provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: &pid_str,
                    balance_type: MarketplaceBalanceType::Ai,
                    amount_in_usd: req.amount_in_usd,
                    is_automatic: req.is_automatic,
                })
                .await?
        } else {
            let cid = customer_id.filter(|s| !s.is_empty()).ok_or_else(|| {
                BillingError::BadData("Payment Provider customer not found".to_string())
            })?;
            let finance_emails = finance_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default();
            let refs: Vec<&str> = finance_emails.iter().map(String::as_str).collect();
            provider
                .generate_invoice_and_charge_customer_with_email(
                    InvoiceCharge {
                        customer_id: &cid,
                        item_text: "AI Balance Recharge",
                        amount_in_usd: req.amount_in_usd,
                    },
                    Some(InvoiceEmailOptions {
                        send_invoice_by_email: send_invoices.unwrap_or(false),
                        recipient_emails: &refs,
                        project_id: Some(&pid_str),
                    }),
                )
                .await?;
            BalanceRecharged::Charged
        };

        match recharged {
            BalanceRecharged::Credited {
                balance_in_cents, ..
            } => Ok(balance_in_cents),
            BalanceRecharged::Charged => {
                let added_cents = (req.amount_in_usd * 100.0).round() as i64;
                sqlx::query_scalar(
                    r#"UPDATE "Project"
                       SET "aiCurrentBalanceInUSDCents" =
                               COALESCE("aiCurrentBalanceInUSDCents", 0) + $2,
                           "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL
                       RETURNING "aiCurrentBalanceInUSDCents"::bigint"#,
                )
                .bind(req.project_id)
                .bind(added_cents)
                .fetch_one(&self.store.pool)
                .await
                .map_err(pg_billing_err)
            }
        }
    }
}

fn extract_reseller_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// `POST /api/reseller-plan/action/:resellerId` (Node's `ResellerPlanAPI.ts`, `#14484` #10, `#16103`):
/// verifies a signed `JsonWebTokenPurpose::Reseller` Bearer JWT scoped to `:resellerId` and
/// supports `activate` (Stripe 100% coupon + `PromoCode` creation), `enhance_tier`,
/// `reduce_tier`, and `refund`.
async fn pg_reseller_plan_action(
    State(state): State<Arc<PgBillingApiState>>,
    AxumPath(reseller_id): AxumPath<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        );
    }
    let Some(token) = extract_reseller_bearer_token(&headers) else {
        return thrown(
            StatusCode::UNAUTHORIZED,
            "Invalid bearer token, or bearer token not provided.",
        );
    };
    let claims = match JsonWebToken::decode_typed::<ResellerClaims>(
        &state.token_signing_key,
        token,
        JsonWebTokenPurpose::Reseller,
        DecodeOptions::default(),
    ) {
        Ok(claims) => claims,
        Err(_) => {
            return thrown(
                StatusCode::UNAUTHORIZED,
                "Invalid bearer token, or bearer token not provided.",
            );
        }
    };
    if !claims
        .reseller_id
        .trim()
        .eq_ignore_ascii_case(reseller_id.trim())
    {
        return thrown(
            StatusCode::FORBIDDEN,
            "Invalid reseller id found in access token",
        );
    }
    let body = parse_optional_json_object(&raw_body);
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let plan_id = body
        .get("plan_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let license_key = body
        .get("uuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if action.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid action.");
    }
    if plan_id.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid reseller plan id.");
    }
    if license_key.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid license key.");
    }

    match execute_reseller_plan_action(
        &state,
        &reseller_id,
        action,
        plan_id,
        license_key,
        &body,
        &headers,
    )
    .await
    {
        Ok(resp) => resp,
        Err(err) => {
            tracing::error!(%err, "Reseller plan action failed");
            unexplained(&headers)
        }
    }
}

async fn execute_reseller_plan_action(
    state: &PgBillingApiState,
    reseller_id: &str,
    action: &str,
    plan_id: &str,
    license_key: &str,
    body: &Map<String, Value>,
    headers: &HeaderMap,
) -> Result<Response, sqlx::Error> {
    type ResellerPlanRow = (Uuid, Uuid, String, Option<i32>, Option<i32>, String);
    let plan_row: Option<ResellerPlanRow> = sqlx::query_as(
        r#"SELECT rp._id, rp."resellerId", r."resellerId", rp."monitorLimit",
                  rp."teamMemberLimit", rp."planType"
           FROM "ResellerPlan" rp
           INNER JOIN "Reseller" r ON r._id = rp."resellerId" AND r."deletedAt" IS NULL
           WHERE rp."planId" = $1 AND rp."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(plan_id)
    .fetch_optional(&state.store.pool)
    .await?;

    let Some((rp_id, reseller_obj_id, row_reseller_id, monitor_limit, seat_limit, plan_type)) =
        plan_row
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Invalid reseller plan id."));
    };
    if row_reseller_id != reseller_id {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            &format!("This plan does not belong to reseller: {reseller_id}"),
        ));
    }

    match action {
        "activate" => {
            let activation_email = body
                .get("activation_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|e| is_valid_email(e))
                .unwrap_or_default();
            if activation_email.is_empty() {
                return Ok(thrown(StatusCode::BAD_REQUEST, "Invalid activation email."));
            }
            let Some(provider) = state.provider.as_ref() else {
                return Ok(thrown(
                    StatusCode::BAD_REQUEST,
                    "Billing is not enabled for this server",
                ));
            };
            let rp_id_str = rp_id.to_string();
            let coupon_metadata = [
                ("licenseKey", license_key),
                ("resellerPlanId", rp_id_str.as_str()),
            ];
            let coupon_id = match provider
                .create_coupon(ResellerCouponRequest {
                    name: reseller_id,
                    percent_off: 100.0,
                    max_redemptions: Some(2),
                    duration_in_months: Some(12 * 20),
                    metadata: &coupon_metadata,
                })
                .await
            {
                Ok(id) => id,
                Err(err) => return Ok(billing_error_response(err, headers)),
            };
            sqlx::query(
                r#"INSERT INTO "PromoCode"
                   (_id, version, "promoCodeId", "resellerId", "resellerPlanId",
                    "userEmail", "planType", "resellerLicenseId", "isPromoCodeUsed",
                    "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, false, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(&coupon_id)
            .bind(reseller_obj_id)
            .bind(rp_id)
            .bind(activation_email)
            .bind(&plan_type)
            .bind(license_key)
            .execute(&state.store.pool)
            .await?;
            let base = state.dashboard_url.trim_end_matches('/');
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("email", activation_email)
                .append_pair("promoCode", &coupon_id)
                .append_pair("partnerId", reseller_id)
                .finish();
            let redirect_url = format!("{base}/accounts/register?{query}");
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "message": "product activated",
                    "redirect_url": redirect_url,
                })),
            )
                .into_response())
        }
        "enhance_tier" | "reduce_tier" => {
            let r = sqlx::query(
                r#"UPDATE "Project"
                   SET "activeMonitorsLimit" = $3,
                       "seatLimit" = $4,
                       "resellerPlanId" = $5,
                       "updatedAt" = NOW()
                   WHERE "resellerLicenseId" = $1
                     AND "resellerId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(license_key)
            .bind(reseller_obj_id)
            .bind(monitor_limit)
            .bind(seat_limit)
            .bind(rp_id)
            .execute(&state.store.pool)
            .await?;
            if r.rows_affected() > 0 {
                Ok((
                    StatusCode::OK,
                    Json(json!({
                        "message": if action == "enhance_tier" { "product enhanced" } else { "product reduced" }
                    })),
                )
                    .into_response())
            } else {
                Ok(thrown(
                    StatusCode::BAD_REQUEST,
                    "Project not found with this license key",
                ))
            }
        }
        "refund" => {
            let project_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT _id
                   FROM "Project"
                   WHERE "resellerLicenseId" = $1
                     AND "resellerId" = $2
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(license_key)
            .bind(reseller_obj_id)
            .fetch_optional(&state.store.pool)
            .await?;
            if let (Some(project_id), Some(table)) = (project_id, find_table("Project")) {
                let query = Map::from_iter([
                    ("_id".to_string(), json!(project_id)),
                    ("resellerLicenseId".to_string(), json!(license_key)),
                    ("resellerId".to_string(), json!(reseller_obj_id)),
                ]);
                let delete = DeleteBy::new(query, InteractionProps::root());
                if let Err(err) = state.pg_service.delete_by(table, delete).await {
                    return Ok(thrown_error(headers, &err));
                }
            }
            Ok((
                StatusCode::OK,
                Json(json!({ "message": "product refunded" })),
            )
                .into_response())
        }
        _ => Ok(thrown(StatusCode::BAD_REQUEST, "Invalid action.")),
    }
}

const CLAIM_RELEASE_FAILED: &str =
    "Failed to release TelemetryUsageBilling claim after provider refusal";

pub(super) fn format_claim_release_outcome(
    provider_err: &str,
    release_err: Option<sqlx::Error>,
    project_id: Uuid,
    report_id: Uuid,
) -> String {
    match release_err {
        None => provider_err.to_string(),
        Some(db_err) => {
            tracing::error!(%db_err, %project_id, %report_id, "{CLAIM_RELEASE_FAILED}");
            format!("{provider_err}; failed to release billing claim: {db_err}")
        }
    }
}

pub(super) fn log_billing_error(message: &str) {
    tracing::error!("{message}");
}
