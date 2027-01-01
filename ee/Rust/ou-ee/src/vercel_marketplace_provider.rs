//! The provider API OneUptime Cloud hosts for Vercel Marketplace, and the webhooks Vercel sends
//! (`/api/marketplace/vercel/...`; Node's `VercelMarketplaceProviderAPI.ts`,
//! `VercelMarketplaceProvider.ts`, `VercelMarketplaceAuth.ts`, `VercelResource.ts`,
//! `VercelMarketplaceResources.ts` and `VercelMarketplaceWebhooks.ts`): what Vercel calls when a
//! team installs OneUptime, adds, changes or deletes a OneUptime resource, or uninstalls
//! (<https://vercel.com/docs/integrations/create-integration/marketplace-api/reference/partner>).
//!
//! Every call carries a token Vercel signed for this integration. It names the installation the
//! call is for, and the person it is made for, with their role in the team; a call Vercel makes
//! on its own names nobody. Each resource is a OneUptime project of its own, owned by the person
//! who added it, on the plan they chose and billed through Vercel
//! ([`crate::vercel_marketplace_billing`]). Its secrets are the environment variables Vercel gives
//! every project connected to it: the OpenTelemetry settings that send its telemetry here.
//!
//! A server that does not sell through Vercel - not OneUptime Cloud, or without the
//! integration's credentials - answers 404.

use crate::billing_hooks::MarketplacePlanChanges;
use crate::cloud_marketplace_adapters::{
    CloudMarketplaceAdapters, CloudMarketplaceSettings, MarketplacePurchase,
    MarketplacePurchaseFacts, PurchaseStatus,
};
use crate::cloud_marketplace_usage::CloudMarketplaceBilling;
use crate::marketplace::verify_vercel_webhook_signature;
use crate::marketplace_api::{iso_millis, marketplace_http_client, MARKETPLACE_HTTP_TIMEOUT};
use crate::marketplace_clients::{
    OidcJwtVerifier, OidcVerifyError, VERCEL_MARKETPLACE_ISSUER, VERCEL_MARKETPLACE_JWKS_URL,
};
use crate::new_account::tell_of_new_account;
use crate::pg_marketplace::{
    insert_marketplace_project, refuse_taken_name, MarketplaceProject, NewProjects,
};
use crate::plan_change_notices::SubscriptionNotices;
use crate::server::is_billing_enabled;
use crate::vercel_marketplace_api::VercelMarketplaceApi;
use crate::vercel_marketplace_billing::{
    change_ingestion_key, find_vercel_plan, said, sellable_plans, vercel_plan_id, VercelBilling,
    VercelInstallation, INGESTION_KEYS, INSTALLATION_ACTIVE,
};
use crate::vercel_marketplace_monitors::{VercelMonitors, MONITOR_PRODUCTION_DOMAINS};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post, put};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_auth::crypto_tokens::PasswordHash;
use ou_billing::{SubscriptionPlan, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::presented_keys::key_hash;
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProducts, SERVER_PRODUCTS_ENV_VAR,
};
use ou_db_pg::{
    find_table, CreateBy, DbError, DeleteBy, InteractionProps, PermissionRefresher, PgService,
};
use ou_domain_core::billing_projects::{PlanChanged, ProjectBillingHooks};
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_notifications::email_address::is_valid_email_address;
use ou_security::email_domain_blocklist::account_refusal;
use ou_telemetry::ingestion_keys::KeySecrets;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RESOURCE_NAME_LENGTH: usize = 100;
const CANNOT_BE_PROVISIONED: &str = "The resource cannot be provisioned as asked.";
const MAX_IDEMPOTENCY_KEY_LENGTH: usize = 200;
/// The longest a rotated key keeps working: 30 days.
const MAX_OLD_KEY_HOURS: f64 = 720.0;
/// The resource's setting that makes its status page (`VERCEL_METADATA_KEYS.createStatusPage`).
const CREATE_STATUS_PAGE: &str = "createStatusPage";
/// What a new status page is made with to get the recommended colours of its uptime bars
/// (`ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY`).
const ADD_RECOMMENDED_BAR_COLOR_RULES: &str = "addRecommendedBarColorRules";
/// The resource's settings (`VERCEL_METADATA_KEYS`): on unless they were turned off.
const METADATA_KEYS: [&str; 2] = ["monitorProductionDomains", "createStatusPage"];
const UNINSTALLED: &str =
    "OneUptime was uninstalled from this team. Install it again from the Vercel Marketplace.";

// ============================================================================
// Refusals (`VercelProviderError`)
// ============================================================================

/// A request OneUptime will not act on, in Vercel's error shape; its user message is shown to
/// the person in Vercel's dashboard.
#[derive(Debug)]
pub struct VercelRefusal {
    status: StatusCode,
    error: Map<String, Value>,
}

impl VercelRefusal {
    fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        let mut error = Map::new();
        error.insert("code".to_string(), json!(code));
        error.insert("message".to_string(), json!(message.into()));
        Self { status, error }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    fn not_found(message: &str) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    fn conflict(message: &str) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    /// What was sent is not valid, field by field.
    fn invalid(message: &str, fields: Vec<(&str, String)>) -> Self {
        let mut refusal = Self::new(StatusCode::BAD_REQUEST, "validation_error", message);
        let fields: Vec<Value> = fields
            .into_iter()
            .map(|(key, message)| json!({ "key": key, "message": message }))
            .collect();
        refusal.error.insert("fields".to_string(), json!(fields));
        refusal
    }

    fn saying(mut self, words: &str) -> Self {
        let user = json!({ "message": words });
        self.error.insert("user".to_string(), user);
        self
    }
}

impl IntoResponse for VercelRefusal {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.error }))).into_response()
    }
}

/// What failed here: Vercel sends the call again.
impl From<String> for VercelRefusal {
    fn from(err: String) -> Self {
        tracing::error!("A Vercel Marketplace call failed: {err}");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "OneUptime could not complete the request. Please retry.",
        )
        .saying("OneUptime could not complete this right now. Please try again in a minute.")
    }
}

impl From<sqlx::Error> for VercelRefusal {
    fn from(err: sqlx::Error) -> Self {
        Self::from(err.to_string())
    }
}

// ============================================================================
// Who is calling (`VercelMarketplaceAuth`)
// ============================================================================

/// The person a call is made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VercelPerson {
    /// Vercel's ID for them.
    pub id: String,
    /// Whether they may install integrations and manage resources; Vercel's read-only roles
    /// (Billing, Viewer) may not.
    pub is_admin: bool,
    /// Their email address, lowercased.
    pub email: Option<String>,
    /// Whether Vercel vouches for it.
    pub is_email_verified: bool,
    /// Their name.
    pub name: Option<String>,
}

/// The caller a token names (`VercelMarketplaceCaller`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VercelCaller {
    /// The team. `None` only for something no team has yet.
    pub account_id: Option<String>,
    /// The installation the token is for.
    pub installation_id: Option<String>,
    /// The person; `None` for a call Vercel makes on its own.
    pub person: Option<VercelPerson>,
}

/// Whether a token's subject names a person: `account:<hex>:user:<hex>`.
fn names_a_person(subject: &str) -> bool {
    let is_id = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    subject
        .strip_prefix("account:")
        .and_then(|rest| rest.split_once(":user:"))
        .is_some_and(|(account, user)| is_id(account) && is_id(user))
}

/// The caller an access token's claims name (`readCaller`). A token that names a person but no
/// role is refused, not read as one Vercel sends on its own, which may do more.
pub fn read_vercel_caller(claims: &Value) -> Result<VercelCaller, String> {
    read_vercel_caller_of(claims, "access_token")
}

/// The caller a token's claims name, for a token of `expected_type` (`readCaller`): an
/// `access_token` for a call, an `id_token` for a sign-in. An ID token is what a sign-in is
/// exchanged for, never a call; an access token never signs anyone in.
pub fn read_vercel_caller_of(claims: &Value, expected_type: &str) -> Result<VercelCaller, String> {
    let text = |key: &str| {
        let value = claims[key].as_str().map(str::trim);
        value.filter(|value| !value.is_empty()).map(str::to_string)
    };
    match &claims["type"] {
        Value::Null => {}
        Value::String(kind) if kind == expected_type => {}
        other => return Err(format!("The token is {other}, not {expected_type}.")),
    }
    let mut caller = VercelCaller {
        account_id: text("account_id"),
        installation_id: text("installation_id"),
        person: None,
    };
    let id = text("user_id");
    if id.is_none() && !text("sub").is_some_and(|subject| names_a_person(&subject)) {
        return Ok(caller);
    }
    let id = id.ok_or("The token names no Vercel user.")?;
    if caller.account_id.is_none() {
        return Err("The token names no Vercel account.".to_string());
    }
    let is_admin = match text("user_role").as_deref() {
        Some("ADMIN") => true,
        Some("USER") => false,
        _ => return Err("The token names no role for its user.".to_string()),
    };
    let verified = match &claims["user_email_verified"] {
        Value::Null => &claims["email_verified"],
        verified => verified,
    };
    caller.person = Some(VercelPerson {
        id,
        is_admin,
        email: text("user_email").map(|email| email.to_lowercase()),
        is_email_verified: *verified == json!(true),
        name: text("user_name"),
    });
    Ok(caller)
}

impl VercelCaller {
    /// Adding, changing and deleting a resource takes an admin of the team, or Vercel itself
    /// (`assertAdminOrSystem`).
    fn assert_admin_or_vercel(&self) -> Result<(), VercelRefusal> {
        match &self.person {
            Some(person) if !person.is_admin => {
                Err(VercelRefusal::forbidden("Only a team admin may do this.")
                    .saying("Only an owner or member of the Vercel team can do this."))
            }
            _ => Ok(()),
        }
    }

    /// The admin a call is made for (`assertAdminUser`).
    fn admin(&self) -> Result<&VercelPerson, VercelRefusal> {
        self.assert_admin_or_vercel()?;
        self.person
            .as_ref()
            .ok_or_else(|| VercelRefusal::forbidden("This call needs a user token."))
    }
}

/// Who owns the project of a new resource.
struct ResourceOwner {
    id: Uuid,
    /// The address Vercel vouches for.
    email: String,
    /// They had no account: this one is kept once the resource is.
    is_new: bool,
}

// ============================================================================
// A resource, as Vercel sees it (`VercelResource`)
// ============================================================================

/// What Vercel shows of a resource, and the OneUptime records it was given
/// (`VercelResourceDetails`): the purchase's `details`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResourceDetails {
    pub(crate) name: String,
    product_id: String,
    pub(crate) metadata: Map<String, Value>,
    telemetry_ingestion_key_id: Option<String>,
    pub(crate) status_page_id: Option<String>,
    provisioned_by_vercel_user_id: Option<String>,
    /// The call that made it, for one Vercel sends again.
    idempotency_key: Option<String>,
}

impl ResourceDetails {
    pub(crate) fn read(purchase: &MarketplacePurchase) -> Self {
        let details = purchase.details.clone().unwrap_or_default();
        let text = |key: &str| {
            let value = details[key].as_str().filter(|value| !value.is_empty());
            value.map(str::to_string)
        };
        Self {
            name: text("name").unwrap_or_else(|| "OneUptime".to_string()),
            product_id: text("productId")
                .or_else(|| purchase.external_offer_id.clone())
                .unwrap_or_default(),
            metadata: details["metadata"].as_object().cloned().unwrap_or_default(),
            telemetry_ingestion_key_id: text("telemetryIngestionKeyId"),
            status_page_id: text("statusPageId"),
            provisioned_by_vercel_user_id: text("provisionedByVercelUserId"),
            idempotency_key: text("idempotencyKey"),
        }
    }

    fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("name".to_string(), json!(self.name));
        json.insert("productId".to_string(), json!(self.product_id));
        json.insert("metadata".to_string(), json!(self.metadata));
        for (key, value) in [
            ("telemetryIngestionKeyId", &self.telemetry_ingestion_key_id),
            ("statusPageId", &self.status_page_id),
            (
                "provisionedByVercelUserId",
                &self.provisioned_by_vercel_user_id,
            ),
            ("idempotencyKey", &self.idempotency_key),
        ] {
            if let Some(value) = value {
                json.insert(key.to_string(), json!(value));
            }
        }
        Value::Object(json)
    }
}

/// Only the settings OneUptime knows, and only as booleans: whoever adds the resource writes
/// them, and is shown them (`readMetadata`).
fn read_metadata(value: &Value) -> Map<String, Value> {
    METADATA_KEYS
        .iter()
        .filter_map(|key| {
            let setting = match &value[*key] {
                Value::Bool(on) => *on,
                Value::String(text) => text.parse().ok()?,
                _ => return None,
            };
            Some((key.to_string(), json!(setting)))
        })
        .collect()
}

/// Whether a resource's setting is on (`isSettingOn`): every one is, unless it was turned off.
pub(crate) fn is_setting_on(metadata: &Map<String, Value>, key: &str) -> bool {
    !matches!(metadata.get(key), Some(Value::Bool(false)))
        && metadata.get(key).and_then(Value::as_str) != Some("false")
}

/// A resource's state on Vercel (`toVercelStatus`).
fn vercel_status(status: Option<PurchaseStatus>) -> &'static str {
    match status {
        Some(PurchaseStatus::Active) => "ready",
        Some(PurchaseStatus::Suspended) => "suspended",
        Some(PurchaseStatus::Cancelled) => "uninstalled",
        _ => "pending",
    }
}

/// A price as the pricing page writes it: `$1`, not `$1.00`.
fn dollars(amount: i64) -> String {
    format!("${amount}")
}

/// A plan as Vercel lists it (`toVercelPlan`): its per-user price is charged for the people in
/// the resource's project, and on every plan active monitors and telemetry as they are used - so
/// every plan needs a payment method, the Free one too.
fn vercel_plan(plan: &SubscriptionPlan) -> Value {
    let name = plan.name();
    let price = plan
        .monthly_subscription_amount_in_usd()
        .filter(|price| *price > 0);
    let per_user = price.map(dollars);
    let mut details = vec![
        json!({
            "label": "Users",
            "value": per_user.as_ref().map_or_else(
                || "No per-user price".to_string(),
                |price| format!("{price} per user per month"),
            ),
        }),
        json!({ "label": "Active monitors", "value": "$1 per monitor per month" }),
        json!({ "label": "Logs, traces and metrics", "value": "$0.10 per GB, kept 15 days" }),
        json!({ "label": "Session replay", "value": "$2 per GB" }),
    ];
    if let Some(days) = plan.trial_period().filter(|days| *days > 0) {
        details.push(json!({
            "label": "Free trial",
            "value": format!("{days} days of the plan and its usage"),
        }));
    }
    json!({
        "id": vercel_plan_id(plan),
        "type": "subscription",
        "scope": "resource",
        "name": name,
        "description": match &per_user {
            Some(price) => format!("OneUptime's {name} plan: {price} per user per month, plus monitors and telemetry as you use them."),
            None => format!("OneUptime's {name} plan: no per-user price. Pay only for monitors and telemetry as you use them."),
        },
        "paymentMethodRequired": true,
        "cost": per_user.map_or_else(
            || "Usage only".to_string(),
            |price| format!("{price}/user/month + usage"),
        ),
        "details": details,
    })
}

/// A text of the request, trimmed and cut to `longest` characters (`clip`).
fn clipped(value: &Value, longest: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(longest).collect())
}

fn read_email(value: &Value) -> Option<String> {
    let email = value.as_str()?.trim().to_lowercase();
    (email.len() <= 100 && is_valid_email_address(&email)).then_some(email)
}

/// The request's JSON object; anything else is one without fields.
fn read_body(bytes: &Bytes) -> Value {
    let body: Option<Value> = serde_json::from_slice(bytes).ok();
    body.filter(Value::is_object).unwrap_or_default()
}

// ============================================================================
// The provider
// ============================================================================

/// The integration's credentials on Vercel.
pub struct VercelClient {
    /// The audience of the tokens Vercel signs for it.
    id: String,
    /// What Vercel signs its webhooks with.
    secret: String,
}

/// Never prints the secret.
impl fmt::Debug for VercelClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelClient")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl VercelClient {
    /// OneUptime Cloud's, once its settings name them (`MarketplaceConfig.isVercelConfigured`).
    pub fn from_env(env: &EnvSource) -> Option<Self> {
        let id = env.get_non_empty("VERCEL_MARKETPLACE_CLIENT_ID");
        let secret = env.get_non_empty("VERCEL_MARKETPLACE_CLIENT_SECRET");
        id.zip(secret)
            .filter(|_| is_billing_enabled(env))
            .map(|(id, secret)| Self { id, secret })
    }
}

/// What Vercel's calls are answered with.
pub struct VercelProvider {
    pool: PgPool,
    /// `None` on a server that does not sell through Vercel.
    client: Option<VercelClient>,
    verifier: Arc<OidcJwtVerifier>,
    jwks_url: String,
    api: VercelMarketplaceApi,
    adapters: CloudMarketplaceAdapters,
    plans: SubscriptionPlans,
    semaphore: Arc<Semaphore>,
    cache: Arc<dyn CacheBackend>,
    /// Who hears that a resource, and with it its project's subscription, changed.
    notices: SubscriptionNotices,
    /// Who hears of a plan changed in Vercel, as of one changed in the Dashboard.
    plan_changes: Arc<dyn ProjectBillingHooks>,
    analytics: Arc<SaasAnalytics>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    public_origin: String,
    /// The server's records, with every table's hooks: a resource's status page is made
    /// through them, as one made in the Dashboard is (`None` makes none), and somebody who left
    /// the Vercel team is taken out of its projects.
    records: Option<Arc<PgService>>,
    /// What completes a resource's new project, who hears of it, and what builds a person's
    /// permissions again once they are in a project, or out of one.
    new_projects: NewProjects,
    /// The `SERVER_PRODUCTS` a master admin starts the server with, and whether telemetry
    /// ingestion is stopped: whether Status Pages is switched off is read with them.
    server_products_env: (String, bool),
}

/// Never prints a secret.
impl fmt::Debug for VercelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelProvider")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl VercelProvider {
    /// The provider over `pool`, with the settings of `env`.
    pub fn from_env(
        pool: PgPool,
        env: &EnvSource,
        semaphore: Arc<Semaphore>,
        cache: Arc<dyn CacheBackend>,
    ) -> Self {
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        Self {
            new_projects: NewProjects::on(pool.clone()),
            pool,
            client: VercelClient::from_env(env),
            verifier: Arc::new(OidcJwtVerifier::new()),
            jwks_url: VERCEL_MARKETPLACE_JWKS_URL.to_string(),
            api: VercelMarketplaceApi::new(marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT)),
            adapters: CloudMarketplaceAdapters::from_settings(&CloudMarketplaceSettings::from_env(
                env,
            )),
            plans: crate::pg_billing::subscription_plans_from_env(env),
            semaphore,
            notices: SubscriptionNotices::from_env(env, Some(Arc::clone(&cache))),
            // Nobody, until it is told who.
            plan_changes: Arc::new(MarketplacePlanChanges::new(Arc::default())),
            analytics: Arc::default(),
            cache,
            encryption_secret: env
                .encryption_secret()
                .unwrap_or_else(|| "secret".to_string()),
            previous_encryption_secret: env.previous_encryption_secret(),
            public_origin: format!("{}://{host}", env.http_protocol()),
            records: None,
            server_products_env: (
                env.get(SERVER_PRODUCTS_ENV_VAR)
                    .unwrap_or_default()
                    .to_string(),
                env.parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, &mut Vec::new()),
            ),
        }
    }

    /// The same, writing what it makes and takes away through the server's records, which
    /// `new_projects` completes its projects with.
    #[must_use]
    pub fn with_records(mut self, new_projects: NewProjects) -> Self {
        self.records = Some(Arc::clone(&new_projects.records));
        self.new_projects = new_projects;
        self
    }

    /// The same, telling `notices` of every resource that changes a project's subscription.
    #[must_use]
    pub fn telling(mut self, notices: SubscriptionNotices) -> Self {
        self.notices = notices;
        self
    }

    /// The same, telling `plan_changes` and `analytics` of every plan changed in Vercel.
    #[must_use]
    pub fn telling_plan_changes(
        mut self,
        plan_changes: Arc<dyn ProjectBillingHooks>,
        analytics: Arc<SaasAnalytics>,
    ) -> Self {
        self.plan_changes = plan_changes;
        self.analytics = analytics;
        self
    }

    /// The same, with Vercel's keys read from `jwks_url` and its API at `api_url` (tests).
    #[must_use]
    pub fn with_vercel_at(mut self, jwks_url: &str, api_url: &str) -> Self {
        self.jwks_url = jwks_url.to_string();
        self.api = self.api.with_base_url(api_url);
        self
    }

    /// The integration's client, where this server sells through Vercel
    /// (`MarketplaceConfig.isVercelConfigured`).
    pub(crate) fn client(&self) -> Option<&VercelClient> {
        self.client.as_ref()
    }

    /// The server's own address (`MarketplaceConfig.getPublicOrigin`).
    pub(crate) fn public_origin(&self) -> &str {
        &self.public_origin
    }

    /// The database.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The server's records, with every table's hooks, when it was given them.
    pub(crate) fn records(&self) -> Option<&Arc<PgService>> {
        self.records.as_ref()
    }

    /// The person a sign-in's one-time `code` is for (`exchangeSsoCode`, then
    /// `verifyToken(idToken, "id_token")`): the ID token Vercel exchanges the code for, once it
    /// is known to be Vercel's and for this integration. The error says whether Vercel's
    /// sign-in could not be checked (`true`, `VercelAuthError`), or Vercel could not be asked.
    pub(crate) async fn sign_in_caller(
        &self,
        client: &VercelClient,
        code: &str,
        state: Option<&str>,
    ) -> Result<VercelCaller, (bool, String)> {
        let id_token = self
            .api
            .exchange_sso_code(&client.id, &client.secret, code, state)
            .await
            .map_err(|err| (false, err.message))?;
        let claims = self
            .verifier
            .verify_rs256(
                &id_token,
                &self.jwks_url,
                &[VERCEL_MARKETPLACE_ISSUER.to_string()],
                std::slice::from_ref(&client.id),
                Utc::now(),
            )
            .await
            .map_err(|err| {
                (
                    !matches!(err, OidcVerifyError::FetchFailed),
                    format!("Vercel's ID token was refused: {err:?}"),
                )
            })?;
        read_vercel_caller_of(&Value::Object(claims), "id_token").map_err(|err| (true, err))
    }

    /// What bills this server's Vercel installations.
    pub fn billing(&self) -> VercelBilling<'_> {
        VercelBilling {
            marketplace: CloudMarketplaceBilling {
                pool: &self.pool,
                adapters: &self.adapters,
                plans: &self.plans,
                semaphore: &self.semaphore,
                cache: self.cache.as_ref(),
                notices: &self.notices,
            },
            api: &self.api,
            encryption_secret: &self.encryption_secret,
            previous_encryption_secret: self.previous_encryption_secret.as_deref(),
        }
    }

    /// Who is calling, once the token is known to be Vercel's and for this integration
    /// (`verifyAuthorizationHeader`).
    async fn caller(&self, headers: &HeaderMap) -> Result<VercelCaller, VercelRefusal> {
        let Some(client) = &self.client else {
            return Err(VercelRefusal::not_found(
                "Vercel Marketplace is not available on this server.",
            ));
        };
        let authorization = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let token = authorization
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim())
            .ok_or_else(|| VercelRefusal::forbidden("The request carries no Vercel token."))?;
        let claims = self
            .verifier
            .verify_rs256(
                token,
                &self.jwks_url,
                &[VERCEL_MARKETPLACE_ISSUER.to_string()],
                std::slice::from_ref(&client.id),
                Utc::now(),
            )
            .await
            .map_err(|err| {
                tracing::warn!("Refused a Vercel Marketplace call: {err:?}");
                VercelRefusal::forbidden("The request could not be authenticated.")
            })?;
        read_vercel_caller(&Value::Object(claims)).map_err(VercelRefusal::forbidden)
    }

    /// The caller of a route about `installation`: a token for one installation is never used
    /// for another (`assertCallerOf`).
    async fn caller_of(
        &self,
        headers: &HeaderMap,
        installation: &str,
    ) -> Result<VercelCaller, VercelRefusal> {
        let caller = self.caller(headers).await?;
        if caller.installation_id.as_deref() != Some(installation) {
            return Err(VercelRefusal::forbidden(
                "The token is not for this installation.",
            ));
        }
        Ok(caller)
    }

    async fn installation(&self, id: &str) -> Result<VercelInstallation, VercelRefusal> {
        let found = self.billing().find_installation(id).await?;
        found.ok_or_else(|| VercelRefusal::not_found("Installation not found."))
    }

    /// A resource, reached through its own installation only.
    async fn resource(
        &self,
        installation: &str,
        resource: &str,
    ) -> Result<MarketplacePurchase, VercelRefusal> {
        let found = self.billing().find_resource(installation, resource).await?;
        found.ok_or_else(|| VercelRefusal::not_found("Resource not found."))
    }

    /// `PUT /v1/installations/{id}` (`upsertInstallation`): the team installed OneUptime, or
    /// Vercel brings the installation up to date - a new token, new scopes, a new contact. The
    /// token is kept, encrypted: it never expires, and every call OneUptime makes to Vercel for
    /// this team is made with it. What Vercel leaves out is cleared, not kept from before.
    async fn upsert_installation(
        &self,
        caller: &VercelCaller,
        installation_id: &str,
        body: &Value,
    ) -> Result<(), VercelRefusal> {
        caller.assert_admin_or_vercel()?;
        let credentials = &body["credentials"];
        let text = |value: &Value| {
            let text = value.as_str().filter(|text| !text.is_empty());
            text.map(str::to_string)
        };
        let Some(access_token) = text(&credentials["access_token"]) else {
            return Err(VercelRefusal::invalid(
                "credentials.access_token is required.",
                vec![("credentials", "An access token is required.".to_string())],
            ));
        };
        let account = &body["account"];
        let scopes: Vec<String> = body["scopes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(text)
            .collect();
        let account_name = clipped(&account["name"], 500);
        let kept: Option<(bool,)> = sqlx::query_as(
            r#"INSERT INTO "VercelMarketplaceInstallation" AS installation (version,
                   "installationId", "vercelAccountId", "accessToken", "tokenType", scopes,
                   "acceptedPolicies", "accountName", "accountUrl", "contactEmail", "contactName",
                   status, "createdByActorType")
               VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'System')
               ON CONFLICT ("installationId") DO UPDATE
               SET "vercelAccountId" = EXCLUDED."vercelAccountId",
                   "accessToken" = EXCLUDED."accessToken", "tokenType" = EXCLUDED."tokenType",
                   scopes = EXCLUDED.scopes, "acceptedPolicies" = EXCLUDED."acceptedPolicies",
                   "accountName" = EXCLUDED."accountName", "accountUrl" = EXCLUDED."accountUrl",
                   "contactEmail" = EXCLUDED."contactEmail",
                   "contactName" = EXCLUDED."contactName", "updatedAt" = NOW(),
                   version = installation.version + 1
               WHERE installation.status = $11 AND installation."deletedAt" IS NULL
               RETURNING (xmax = 0)"#,
        )
        .bind(installation_id)
        .bind(&caller.account_id)
        .bind(ou_crypto::encrypt(&access_token, &self.encryption_secret))
        .bind(text(&credentials["token_type"]).unwrap_or_else(|| "Bearer".to_string()))
        .bind(json!(scopes))
        .bind(json!(body["acceptedPolicies"]
            .as_object()
            .cloned()
            .unwrap_or_default()))
        .bind(&account_name)
        .bind(clipped(&account["url"], 500))
        .bind(read_email(&account["contact"]["email"]))
        .bind(clipped(&account["contact"]["name"], 500))
        .bind(INSTALLATION_ACTIVE)
        .fetch_optional(&self.pool)
        .await?;
        let (is_new,) = kept.ok_or_else(|| {
            VercelRefusal::conflict("This installation was uninstalled.").saying(UNINSTALLED)
        })?;
        if is_new {
            let team = account_name.or_else(|| caller.account_id.clone());
            tracing::info!(
                "Vercel installation {installation_id} ({}) installed OneUptime.",
                team.unwrap_or_default()
            );
        }
        Ok(())
    }

    /// `POST /v1/installations/{id}/resources` (`provisionResource`): the team adds a OneUptime
    /// resource. It becomes a project of its own, owned by the person who added it, on the plan
    /// they chose and billed through Vercel, with an ingestion key whose value is returned in the
    /// resource's secrets. All of it is made, or none: a call Vercel sends again with the same
    /// `Idempotency-Key`, as it got no answer, is answered with what the first one made.
    async fn provision_resource(
        &self,
        caller: &VercelCaller,
        installation_id: &str,
        body: &Value,
        idempotency_key: Option<String>,
    ) -> Result<Value, VercelRefusal> {
        let person = caller.admin()?;
        let installation = self.installation(installation_id).await?;
        if installation.status != INSTALLATION_ACTIVE {
            return Err(
                VercelRefusal::conflict("This installation was uninstalled.").saying(UNINSTALLED),
            );
        }
        let name = body["name"].as_str().unwrap_or_default().trim();
        let product = body["productId"].as_str().unwrap_or_default();
        let plan = body["billingPlanId"]
            .as_str()
            .and_then(|plan| find_vercel_plan(&self.plans, plan));
        let mut fields = Vec::new();
        if name.is_empty() {
            fields.push(("name", "Enter a name for the resource.".to_string()));
        } else if name.chars().count() > MAX_RESOURCE_NAME_LENGTH {
            fields.push((
                "name",
                format!("A name can be at most {MAX_RESOURCE_NAME_LENGTH} characters."),
            ));
        }
        if plan.is_none() {
            let choose = "Choose one of OneUptime's plans.".to_string();
            fields.push(("billingPlanId", choose));
        }
        if product.is_empty() {
            fields.push(("productId", "The product is required.".to_string()));
        }
        let (Some(plan), true) = (plan, fields.is_empty()) else {
            return Err(VercelRefusal::invalid(CANNOT_BE_PROVISIONED, fields));
        };

        let mut tx = self.pool.begin().await?;
        // One at a time for each installation.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("vercel-marketplace-provision:{installation_id}"))
            .execute(&mut *tx)
            .await?;
        let earlier: Option<String> = sqlx::query_scalar(
            r#"SELECT "externalSubscriptionId" FROM "MarketplaceSubscription"
               WHERE "marketplace" = 'Vercel' AND "externalCustomerId" = $1
                 AND "details" ->> 'idempotencyKey' = $2 AND "deletedAt" IS NULL
                 AND "createdAt" > NOW() - INTERVAL '24 hours'"#,
        )
        .bind(installation_id)
        .bind(&idempotency_key)
        .fetch_optional(&mut *tx)
        .await?;
        let resource_id = match earlier {
            Some(resource_id) => {
                // Close the transaction and release the advisory lock before issuing
                // subsequent pool queries so retries never hold locks or deadlock small pools.
                tx.rollback().await?;
                resource_id
            }
            None => {
                let ResourceOwner {
                    id: owner,
                    email,
                    is_new,
                } = self.owner(&mut tx, person).await?;
                if let Some(taken) = refuse_taken_name(&mut *tx, owner, name).await? {
                    return Err(VercelRefusal::invalid(
                        CANNOT_BE_PROVISIONED,
                        vec![("name", taken.to_string())],
                    ));
                }
                let resource_id = Uuid::new_v4().to_string();
                let project = MarketplaceProject {
                    name,
                    owner,
                    marketplace: "Vercel",
                    plan,
                    now: Utc::now(),
                };
                let project_id = insert_marketplace_project(&mut tx, project).await?;
                let key = self
                    .insert_ingestion_key(&mut *tx, project_id, name, Some(owner))
                    .await?;
                let details = ResourceDetails {
                    name: name.to_string(),
                    product_id: product.to_string(),
                    metadata: read_metadata(&body["metadata"]),
                    telemetry_ingestion_key_id: Some(key.to_string()),
                    status_page_id: None,
                    provisioned_by_vercel_user_id: Some(person.id.clone()),
                    idempotency_key,
                };
                sqlx::query(
                    r#"INSERT INTO "MarketplaceSubscription" (version, "marketplace",
                           "externalSubscriptionId", "externalCustomerId", "externalOfferId",
                           "externalPlanId", "purchaserEmail", details, status, "projectId",
                           "linkedByUserId", "linkedAt", "lastSyncedAt", "usageReportedUntil",
                           "unreportedUsageInUSD", "createdByActorType")
                       VALUES (1, 'Vercel', $1, $2, $3, $4, $5, $6, 'Active', $7, $8, NOW(), NOW(),
                               NOW(), 0, 'System')"#,
                )
                .bind(&resource_id)
                .bind(installation_id)
                .bind(product)
                .bind(vercel_plan_id(plan))
                .bind(email)
                .bind(details.to_json())
                .bind(project_id)
                .bind(owner)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                if let (Some(records), true) = (&self.records, is_new) {
                    tell_of_new_account(records, owner).await;
                }
                self.notices
                    .subscription_changed(&self.pool, project_id, &[])
                    .await;
                self.new_projects.complete(project_id, owner).await;
                self.tell_of_new_key(key).await;
                tracing::info!("Vercel installation {installation_id} provisioned resource {resource_id} as project {project_id}.");
                resource_id
            }
        };
        let purchase = self.resource(installation_id, &resource_id).await?;
        let purchase = self.ensure_ingestion_key(purchase).await?;
        let purchase = self.ensure_status_page(purchase).await?;
        let mut answer = self.describe(&purchase);
        answer["secrets"] = self.secrets(&purchase).await?;
        Ok(answer)
    }

    /// The resource's ingestion key, made anew when its row is missing or soft-deleted
    /// (`VercelMarketplaceResources.provision`), so a replayed provision never hands out a
    /// revoked key or empty secrets (#21049).
    async fn ensure_ingestion_key(
        &self,
        purchase: MarketplacePurchase,
    ) -> Result<MarketplacePurchase, VercelRefusal> {
        let mut details = ResourceDetails::read(&purchase);
        let active: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "TelemetryIngestionKey"
               WHERE _id::text = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(details.telemetry_ingestion_key_id.as_deref())
        .fetch_optional(&self.pool)
        .await?;
        let Some(project_id) = purchase.project_id.filter(|_| active.is_none()) else {
            return Ok(purchase);
        };
        let key = self
            .insert_ingestion_key(&self.pool, project_id, &details.name, None)
            .await?;
        self.tell_of_new_key(key).await;
        details.telemetry_ingestion_key_id = Some(key.to_string());
        self.save(&purchase, &details, None).await?;
        let installation = purchase.external_customer_id.as_deref().unwrap_or_default();
        self.resource(installation, &purchase.external_subscription_id)
            .await
    }

    /// The resource's status page, made unless it has one, the person who added it turned it
    /// off, or the server has Status Pages switched off (`provision`'s last step). Asked again
    /// when Vercel sends the provisioning again, so one that failed part way ends with one
    /// page. Best effort: the resource is provisioned without one, and the log says why.
    async fn ensure_status_page(
        &self,
        purchase: MarketplacePurchase,
    ) -> Result<MarketplacePurchase, VercelRefusal> {
        let mut details = ResourceDetails::read(&purchase);
        let (Some(records), Some(project_id), None) = (
            self.records.as_ref(),
            purchase.project_id,
            details.status_page_id.as_ref(),
        ) else {
            return Ok(purchase);
        };
        if !is_setting_on(&details.metadata, CREATE_STATUS_PAGE) {
            return Ok(purchase);
        }
        let Some(page) = self
            .create_status_page(records, project_id, &purchase, &details.name)
            .await
        else {
            return Ok(purchase);
        };
        details.status_page_id = Some(page.to_string());
        self.save(&purchase, &details, None).await?;
        let installation = purchase.external_customer_id.as_deref().unwrap_or_default();
        self.resource(installation, &purchase.external_subscription_id)
            .await
    }

    /// A public status page named after the resource, as the Dashboard makes one: with the
    /// recommended colours of its uptime bars (`createStatusPage`). `None`, said in the log,
    /// when it could not be made.
    async fn create_status_page(
        &self,
        records: &Arc<PgService>,
        project_id: Uuid,
        purchase: &MarketplacePurchase,
        name: &str,
    ) -> Option<Uuid> {
        let not_made =
            format!("Could not make a status page for the Vercel resource in project {project_id}");
        let (starting_value, is_telemetry_ingestion_stopped) = &self.server_products_env;
        let products = ServerProducts::new(
            Arc::clone(records),
            starting_value,
            *is_telemetry_ingestion_stopped,
        );
        if let Some(reason) = products
            .off_reason_of_server_work(ProductKey::StatusPages)
            .await
        {
            let off = OffProduct {
                product: ProductKey::StatusPages,
                reason,
            };
            tracing::error!("{not_made}: {}", product_off_message(off));
            return None;
        }
        let owner: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "linkedByUserId" FROM "MarketplaceSubscription" WHERE _id = $1"#,
        )
        .bind(purchase.id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let mut page = Map::new();
        page.insert("projectId".to_string(), json!(project_id.to_string()));
        page.insert("name".to_string(), json!(name));
        page.insert("pageTitle".to_string(), json!(name));
        page.insert("isPublicStatusPage".to_string(), json!(true));
        page.extend(owner.map(|owner| ("createdByUserId".to_string(), json!(owner.to_string()))));
        let props = InteractionProps {
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::root()
        };
        let mut create = CreateBy::new(page, props);
        create
            .misc_data_props
            .insert(ADD_RECOMMENDED_BAR_COLOR_RULES.to_string(), json!(true));
        let table = find_table("StatusPage")?;
        let created = match records.create_with(table, create).await {
            Ok(created) => created,
            Err(err) => {
                tracing::error!("{not_made}: {err}");
                return None;
            }
        };
        let id = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read);
        id.and_then(|id| Uuid::parse_str(&id).ok())
    }

    /// The OneUptime user who owns the new resource's project (`findOrCreateOwner`): the one with
    /// the email address Vercel vouches for, or a new one with it. Nobody signs in here.
    async fn owner(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        person: &VercelPerson,
    ) -> Result<ResourceOwner, VercelRefusal> {
        let Some(email) = person.email.clone().filter(|_| person.is_email_verified) else {
            return Err(VercelRefusal::forbidden("The user's email address is not verified.")
                .saying("OneUptime needs your verified email address. Verify the email address of your Vercel account, then add OneUptime again."));
        };
        if !is_valid_email_address(&email) {
            return Err(VercelRefusal::new(
                StatusCode::BAD_REQUEST,
                "validation_error",
                "The user's email address is not valid.",
            ));
        }
        let settings: Option<(Option<bool>, Option<bool>, Option<String>)> = sqlx::query_as(
            r#"SELECT "disableSignup", "disableUserProjectCreation", "blockedEmailDomains"
               FROM "GlobalConfig"
               WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(&mut **tx)
        .await?;
        let (is_sign_up_off, is_project_creation_off, blocked_domains) =
            settings.unwrap_or_default();
        let project_creation_restricted = || {
            VercelRefusal::forbidden("Project creation is restricted to admin users.").saying(
                "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.",
            )
        };
        let existing: Option<(Uuid, bool, bool, bool)> = sqlx::query_as(
            r#"SELECT _id, COALESCE("isBlocked", false), COALESCE("isEmailVerified", false),
                      COALESCE("isMasterAdmin", false)
               FROM "User" WHERE email = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(&email)
        .fetch_optional(&mut **tx)
        .await?;
        match existing {
            Some((_, true, _, _)) => {
                return Err(VercelRefusal::forbidden("The OneUptime account is blocked.").saying(
                    "The OneUptime account with your email address is blocked. Contact OneUptime support.",
                ))
            }
            // Someone other than the address's owner may have registered it: the project is
            // theirs once they have proved the mailbox.
            Some((_, _, false, _)) => {
                return Err(VercelRefusal::forbidden("The OneUptime account's email address is not verified.")
                    .saying("A OneUptime account with your email address exists, but its email address is not verified. Sign in at oneuptime.com and verify it, then add OneUptime again."))
            }
            Some((id, _, _, is_master_admin)) => {
                if is_project_creation_off == Some(true) && !is_master_admin {
                    return Err(project_creation_restricted());
                }
                return Ok(ResourceOwner {
                    id,
                    email,
                    is_new: false,
                });
            }
            None => {}
        }
        if is_sign_up_off == Some(true) {
            return Err(VercelRefusal::forbidden("Sign up is disabled.")
                .saying("OneUptime is not taking new accounts right now."));
        }
        if is_project_creation_off == Some(true) {
            return Err(project_creation_restricted());
        }
        // OneUptime Cloud makes no account that a sign-up would be refused.
        if let Some(refusal) = account_refusal(&email, true, blocked_domains.as_deref()) {
            return Err(
                VercelRefusal::forbidden("The user's email address is not accepted.")
                    .saying(refusal),
            );
        }
        let id = Uuid::new_v4();
        let salt = PasswordHash::generate_salt();
        // One nobody knows: they sign in from Vercel, or reset it.
        let password =
            PasswordHash::hash(&Uuid::new_v4().to_string(), &salt, &self.encryption_secret)
                .map_err(said)?;
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, name, email, slug, password, "passwordSalt",
                                   "isPasswordGenerated", "isEmailVerified", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, true, true, 'System')"#,
        )
        .bind(id)
        .bind(
            person
                .name
                .as_deref()
                .map(|name| name.chars().take(50).collect::<String>()),
        )
        .bind(&email)
        .bind(format!("user-{}", id.simple()))
        .bind(password)
        .bind(salt)
        .execute(&mut **tx)
        .await?;
        Ok(ResourceOwner {
            id,
            email,
            is_new: true,
        })
    }

    /// A new ingestion key for the resource (`createKey`), stored as every ingestion key is, so
    /// the ingest finds it by what the Vercel projects send, and written down as the project's, so
    /// that no other project can ever take it. Written into `database`, which may be the resource's
    /// own transaction; [`Self::tell_of_new_key`] tells of it afterwards.
    async fn insert_ingestion_key(
        &self,
        database: impl sqlx::PgExecutor<'_>,
        project_id: Uuid,
        resource_name: &str,
        created_by: Option<Uuid>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let secrets = KeySecrets::new(self.encryption_secret.as_str(), None);
        let key = Uuid::new_v4().to_string();
        let (secret, lookup_hash) = secrets.stored(&key);
        sqlx::query(
            r#"WITH "whose" AS (
                   INSERT INTO "ou_presented_keys" ("key_hash", "project_id") VALUES ($7, $2)
               )
               INSERT INTO "TelemetryIngestionKey" (_id, version, "projectId", name, description,
                   "createdByUserId", "createdByActorType", "secretKey", "secretKeyHash", "keyType")
               VALUES ($1, 1, $2, 'Vercel', $3, $4,
                   CASE WHEN $4::uuid IS NULL THEN 'System' ELSE 'User' END, $5, $6, 'Server')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(
            format!("Made for the Vercel resource {resource_name}. The Vercel projects connected to it send their traces with it (OTEL_EXPORTER_OTLP_HEADERS), and their log and trace drains too.")
                .chars()
                .take(500)
                .collect::<String>(),
        )
        .bind(created_by)
        .bind(secret)
        .bind(lookup_hash)
        .bind(key_hash("TelemetryIngestionKey", "secretKey", &key))
        .execute(database)
        .await?;
        Ok(id)
    }

    /// The project's audit log hears of a key made for a resource, and so do the pages open on
    /// its keys, as of one made in the Dashboard.
    async fn tell_of_new_key(&self, key: Uuid) {
        if let Some(records) = &self.records {
            records.announce_insert(INGESTION_KEYS, &[key]).await;
        }
    }

    /// The environment variables of the Vercel projects connected to the resource
    /// (`getSecrets`), from its current ingestion key.
    async fn secrets(&self, purchase: &MarketplacePurchase) -> Result<Value, VercelRefusal> {
        let key = ResourceDetails::read(purchase).telemetry_ingestion_key_id;
        let stored: Option<String> = sqlx::query_scalar(
            r#"SELECT "secretKey" FROM "TelemetryIngestionKey"
               WHERE _id::text = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        let stored = stored.ok_or_else(|| "the resource's ingestion key is missing".to_string())?;
        let key = ou_crypto::try_read_stored_value(
            &stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        );
        let key = key.map_err(|err| format!("the resource's ingestion key: {err}"))?;
        if key.is_empty() {
            return Err("the resource's ingestion key is empty".to_string().into());
        }
        Ok(json!([
            { "name": "OTEL_EXPORTER_OTLP_ENDPOINT", "value": format!("{}/otlp", self.public_origin) },
            { "name": "OTEL_EXPORTER_OTLP_HEADERS", "value": format!("x-oneuptime-token={key}") },
            { "name": "OTEL_EXPORTER_OTLP_PROTOCOL", "value": "http/protobuf" },
            { "name": "ONEUPTIME_TELEMETRY_INGESTION_KEY", "value": key },
        ]))
    }

    /// The resource as Vercel's Get Resource and Update Resource describe it (`toResponse`).
    fn describe(&self, purchase: &MarketplacePurchase) -> Value {
        let details = ResourceDetails::read(purchase);
        let mut answer = json!({
            "id": purchase.external_subscription_id,
            "productId": details.product_id,
            "name": details.name,
            "metadata": details.metadata,
            "status": vercel_status(purchase.status),
        });
        let plan = purchase.external_plan_id.as_deref();
        if let Some(plan) = plan.and_then(|plan| find_vercel_plan(&self.plans, plan)) {
            answer["billingPlan"] = vercel_plan(plan);
        }
        answer
    }

    async fn save(
        &self,
        purchase: &MarketplacePurchase,
        details: &ResourceDetails,
        plan: Option<String>,
    ) -> Result<(), VercelRefusal> {
        let facts = MarketplacePurchaseFacts {
            details: Some(details.to_json()),
            external_plan_id: plan,
            ..MarketplacePurchaseFacts::default()
        };
        let marketplace = self.billing().marketplace;
        Ok(marketplace.update_purchase(purchase, &facts, None).await?)
    }

    /// `PATCH /v1/installations/{id}/resources/{resourceId}` (`updateResource`): the team renamed
    /// the resource, changed its settings or its plan in Vercel, and its project with it.
    async fn update_resource(
        &self,
        caller: &VercelCaller,
        installation: &str,
        resource: &str,
        body: &Value,
    ) -> Result<Value, VercelRefusal> {
        caller.admin()?;
        let purchase = self.resource(installation, resource).await?;
        let Some(project_id) = purchase
            .project_id
            .filter(|_| purchase.status != Some(PurchaseStatus::Cancelled))
        else {
            return Err(VercelRefusal::conflict("This resource was deleted."));
        };
        let mut details = ResourceDetails::read(&purchase);
        let mut new_name = None;
        if !body["name"].is_null() {
            let name = body["name"].as_str().unwrap_or_default().trim();
            if name.is_empty() || name.chars().count() > MAX_RESOURCE_NAME_LENGTH {
                let says = format!("Enter a name of 1 to {MAX_RESOURCE_NAME_LENGTH} characters.");
                return Err(VercelRefusal::invalid(
                    "The name is not valid.",
                    vec![("name", says)],
                ));
            }
            if details.name != name {
                details.name = name.to_string();
                new_name = Some(name);
            }
        }
        let plan = match body["billingPlanId"].as_str() {
            Some(plan) => Some(find_vercel_plan(&self.plans, plan).ok_or_else(|| {
                let choose = "Choose one of OneUptime's plans.".to_string();
                VercelRefusal::invalid(
                    "The plan is not one of OneUptime's.",
                    vec![("billingPlanId", choose)],
                )
            })?),
            None => None,
        };
        let were_monitors_on = is_setting_on(&details.metadata, MONITOR_PRODUCTION_DOMAINS);
        details.metadata.extend(read_metadata(&body["metadata"]));
        // Named as it is: the project keeps its plan, which may be priced by the year.
        let new_plan = plan.filter(|plan| {
            purchase.external_plan_id.as_deref() != Some(vercel_plan_id(plan).as_str())
        });
        self.change_project(project_id, new_name, new_plan).await?;
        self.save(&purchase, &details, plan.map(vercel_plan_id))
            .await?;
        let updated = self.resource(installation, resource).await?;
        // Turned on: the connected projects still without a monitor get theirs.
        if let (false, true, Some(monitors)) = (
            were_monitors_on,
            is_setting_on(&details.metadata, MONITOR_PRODUCTION_DOMAINS),
            self.monitors(),
        ) {
            monitors.add_missing_monitors(&updated).await?;
        }
        Ok(self.describe(&updated))
    }

    /// The project takes the resource's new name, if it was given one, and the plan if the team
    /// chose another: people hear of that as of one changed in the Dashboard
    /// (`ProjectService.changePlan`). Without a new name the project keeps its own, which may be
    /// one it was given in OneUptime.
    async fn change_project(
        &self,
        project_id: Uuid,
        name: Option<&str>,
        plan: Option<&SubscriptionPlan>,
    ) -> Result<(), sqlx::Error> {
        if name.is_none() && plan.is_none() {
            return Ok(());
        }
        let new_plan_id = plan.and_then(SubscriptionPlan::monthly_plan_id);
        let mut transaction = self.pool.begin().await?;
        let before: Option<(Option<String>, i64)> = sqlx::query_as(
            r#"WITH before AS (
                   SELECT _id, "paymentProviderPlanId" FROM "Project"
                   WHERE _id = $1 AND "deletedAt" IS NULL FOR UPDATE
               )
               UPDATE "Project" project
               SET name = COALESCE($2, project.name),
                   "paymentProviderPlanId" = COALESCE($3, project."paymentProviderPlanId"),
                   "planName" = COALESCE($4, project."planName"), "updatedAt" = NOW(),
                   version = project.version + 1
               FROM before WHERE project._id = before._id
               RETURNING before."paymentProviderPlanId",
                   (SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
                    WHERE "projectId" = project._id AND "deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .bind(name)
        .bind(new_plan_id)
        .bind(plan.map(SubscriptionPlan::name))
        .fetch_optional(&mut *transaction)
        .await?;
        let moved = before
            .zip(new_plan_id)
            .filter(|((from, _), to)| from.as_deref() != Some(*to));
        let Some(((from_plan_id, seats), to_plan_id)) = moved else {
            return transaction.commit().await;
        };
        let change = PlanChanged {
            project_id,
            from_plan_id,
            to_plan_id: to_plan_id.to_string(),
            subscription_ids_pending_cancellation: Vec::new(),
        };
        if let Some(owed) = self.plan_changes.owed_for(&change) {
            owed.write_on(&mut transaction).await?;
        }
        transaction.commit().await?;
        self.analytics
            .on_plan_changed(
                &self.pool,
                &self.plans,
                project_id,
                change.from_plan_id.as_deref(),
                to_plan_id,
                seats.unsigned_abs(),
            )
            .await;
        self.plan_changes.after_plan_change(&change).await;
        Ok(())
    }

    /// What makes the connected projects' monitors, on a server whose records it can make them
    /// with.
    fn monitors(&self) -> Option<VercelMonitors<'_>> {
        let records = self.records.as_ref()?;
        let (starting_value, is_telemetry_ingestion_stopped) = &self.server_products_env;
        Some(VercelMonitors {
            billing: self.billing(),
            records,
            server_products: (starting_value, *is_telemetry_ingestion_stopped),
        })
    }

    /// `POST .../resources/{resourceId}/secrets/rotate` (`rotateSecrets`): new secrets at once.
    /// The old key keeps working for as many hours as Vercel asks, so deployments built with it
    /// keep sending until they are deployed again. It is seen to before the resource names the
    /// new one: a call that failed half way, sent again, still knows which key to stop.
    async fn rotate_secrets(
        &self,
        caller: &VercelCaller,
        installation: &str,
        resource: &str,
        body: &Value,
    ) -> Result<Value, VercelRefusal> {
        caller.assert_admin_or_vercel()?;
        let purchase = self.resource(installation, resource).await?;
        let Some(project_id) = purchase
            .project_id
            .filter(|_| purchase.status != Some(PurchaseStatus::Cancelled))
        else {
            return Err(VercelRefusal::conflict("This resource was deleted."));
        };
        let mut details = ResourceDetails::read(&purchase);
        let key = self
            .insert_ingestion_key(&self.pool, project_id, &details.name, None)
            .await?;
        self.tell_of_new_key(key).await;
        let old = details.telemetry_ingestion_key_id.replace(key.to_string());
        if let Some(old) = old.and_then(|old| Uuid::parse_str(&old).ok()) {
            let hours = body["delayOldSecretsExpirationHours"]
                .as_f64()
                .unwrap_or_default()
                .clamp(0.0, MAX_OLD_KEY_HOURS);
            let kept_for = ChronoDuration::seconds((hours * 3600.0).round() as i64);
            // No key is given an expiry that has passed: one kept for no time is turned off.
            let (column, value) = if kept_for > ChronoDuration::zero() {
                ("expiresAt", json!(iso_millis(Utc::now() + kept_for)))
            } else {
                ("isEnabled", json!(false))
            };
            change_ingestion_key(&self.new_projects.records, old, column, value).await?;
        }
        self.save(&purchase, &details, None).await?;
        let rotated = self.resource(installation, resource).await?;
        Ok(json!({ "sync": true, "secrets": self.secrets(&rotated).await? }))
    }
}

// ============================================================================
// The routes
// ============================================================================

type Provider = State<Arc<VercelProvider>>;
type Answer = Result<Json<Value>, VercelRefusal>;

/// The routes Vercel calls (`/marketplace/vercel/...`): the integration's Base URL, and its
/// Webhook URL.
pub fn build_vercel_marketplace_router(provider: Arc<VercelProvider>) -> Router {
    Router::new()
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}",
            // Plans are per resource: an installation has none to change.
            put(upsert_installation)
                .get(get_installation)
                .patch(get_installation)
                .delete(delete_installation),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/plans",
            get(installation_plans),
        )
        .route(
            "/marketplace/vercel/v1/products/{product_slug}/plans",
            get(product_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources",
            post(provision_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}",
            get(get_resource)
                .patch(update_resource)
                .delete(delete_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/plans",
            get(resource_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/secrets/rotate",
            post(rotate_secrets),
        )
        .route("/marketplace/vercel/webhook", post(webhook))
        .with_state(provider)
}

async fn upsert_installation(
    State(provider): Provider,
    Path(installation): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, VercelRefusal> {
    let caller = provider.caller_of(&headers, &installation).await?;
    provider
        .upsert_installation(&caller, &installation, &read_body(&body))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Nothing is billed at installation level.
async fn get_installation(
    State(provider): Provider,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Answer {
    provider.caller_of(&headers, &installation).await?;
    provider.installation(&installation).await?;
    Ok(Json(json!({})))
}

/// `deleteInstallation`: the team uninstalled OneUptime. Its resources' telemetry stops now; the
/// rest - their projects, each billed first for what it used, the final invoice, and telling
/// Vercel billing is finalized - is done in the background, and by the hourly billing job until
/// it is done. Until then the installation is not `finalized`.
async fn delete_installation(
    State(provider): Provider,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let caller = provider.caller_of(&headers, &installation).await?;
    caller.assert_admin_or_vercel()?;
    let finalized = uninstall(&provider, &installation).await?;
    Ok(Json(json!({ "finalized": finalized })))
}

/// `requestDeletion`, for the route and the webhook: either one does it.
async fn uninstall(provider: &Arc<VercelProvider>, installation: &str) -> Result<bool, String> {
    let billing = provider.billing();
    let Some(found) = billing.find_installation(installation).await? else {
        return Ok(true);
    };
    let records = &provider.new_projects.records;
    let is_done = billing.request_deletion(records, &found).await?;
    if !is_done {
        let provider = Arc::clone(provider);
        // Vercel is answered now.
        ou_runtime::requests::spawn(async move {
            let records = &provider.new_projects.records;
            let billing = provider.billing();
            billing.finish_deletion_now(records, &found).await;
        });
    }
    Ok(is_done)
}

async fn installation_plans(
    State(provider): Provider,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Answer {
    provider.caller_of(&headers, &installation).await?;
    Ok(Json(json!({ "plans": [] })))
}

fn plans(provider: &VercelProvider) -> Json<Value> {
    let plans: Vec<Value> = sellable_plans(&provider.plans).map(vercel_plan).collect();
    Json(json!({ "plans": plans }))
}

/// Asked before anything is installed, too: the token then names no installation.
async fn product_plans(State(provider): Provider, headers: HeaderMap) -> Answer {
    provider.caller(&headers).await?;
    Ok(plans(&provider))
}

async fn provision_resource(
    State(provider): Provider,
    Path(installation): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Answer {
    let caller = provider.caller_of(&headers, &installation).await?;
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|key| key.to_str().ok())
        .map(str::trim)
        .filter(|key| !key.is_empty() && key.len() <= MAX_IDEMPOTENCY_KEY_LENGTH)
        .map(str::to_string);
    let request = read_body(&body);
    let provisioned =
        provider.provision_resource(&caller, &installation, &request, idempotency_key);
    Ok(Json(provisioned.await?))
}

async fn get_resource(
    State(provider): Provider,
    Path((installation, resource)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    provider.caller_of(&headers, &installation).await?;
    let purchase = provider.resource(&installation, &resource).await?;
    Ok(Json(provider.describe(&purchase)))
}

async fn update_resource(
    State(provider): Provider,
    Path((installation, resource)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Answer {
    let caller = provider.caller_of(&headers, &installation).await?;
    let request = read_body(&body);
    let updated = provider.update_resource(&caller, &installation, &resource, &request);
    Ok(Json(updated.await?))
}

/// The team deleted the resource: its project goes once its final usage is billed.
async fn delete_resource(
    State(provider): Provider,
    Path((installation, resource)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, VercelRefusal> {
    let caller = provider.caller_of(&headers, &installation).await?;
    caller.assert_admin_or_vercel()?;
    let billing = provider.billing();
    if let Some(purchase) = billing.find_resource(&installation, &resource).await? {
        let records = &provider.new_projects.records;
        billing.deprovision(records, &purchase).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn resource_plans(
    State(provider): Provider,
    Path((installation, resource)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    provider.caller_of(&headers, &installation).await?;
    provider.resource(&installation, &resource).await?;
    Ok(plans(&provider))
}

async fn rotate_secrets(
    State(provider): Provider,
    Path((installation, resource)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Answer {
    let caller = provider.caller_of(&headers, &installation).await?;
    let request = read_body(&body);
    let rotated = provider.rotate_secrets(&caller, &installation, &resource, &request);
    Ok(Json(rotated.await?))
}

// ============================================================================
// The webhooks (`VercelMarketplaceWebhooks`)
// ============================================================================

/// The events that make, move and delete the connected projects' monitors
/// (`VercelMarketplaceWebhooks`, [`crate::vercel_marketplace_monitors`]).
const PROJECT_MONITOR_EVENTS: [&str; 5] = [
    "integration-resource.project-connected",
    "integration-resource.project-disconnected",
    "deployment.succeeded",
    "deployment.ready",
    "deployment.promoted",
];

/// What Vercel tells the integration, signed with its client secret: an invoice unpaid at the end
/// of Vercel's 15 days of retries suspends the team's resources - their projects keep their data
/// and stop being served, as a card customer's do - and paying it brings them back; the team
/// uninstalled OneUptime; someone left the team; a project was connected, disconnected or
/// deployed to production, which makes, deletes or completes its monitor. Anything else is
/// acknowledged and ignored. Answered 200 once done with, and 503 to have it delivered again.
async fn webhook(State(provider): Provider, headers: HeaderMap, body: Bytes) -> Response {
    let answer = |status: StatusCode, body: Value| (status, Json(body)).into_response();
    let Some(client) = &provider.client else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let signature = headers
        .get("x-vercel-signature")
        .and_then(|signature| signature.to_str().ok())
        .unwrap_or_default();
    if !verify_vercel_webhook_signature(&body, signature, &client.secret) {
        tracing::warn!("Refused a Vercel webhook: its signature is not valid.");
        let message = json!({ "message": "Not authorized." });
        return answer(StatusCode::UNAUTHORIZED, message);
    }
    let event = read_body(&body);
    let Some(kind) = event["type"].as_str().filter(|kind| !kind.is_empty()) else {
        let message = json!({ "message": "Not a Vercel webhook." });
        return answer(StatusCode::BAD_REQUEST, message);
    };
    match act_on(&provider, kind, &event["payload"]).await {
        Ok(()) => answer(StatusCode::OK, json!({ "received": true })),
        Err(err) => {
            tracing::error!("Vercel webhook {kind} failed: {err}");
            let message = json!({ "message": "Please retry." });
            answer(StatusCode::SERVICE_UNAVAILABLE, message)
        }
    }
}

async fn act_on(provider: &Arc<VercelProvider>, kind: &str, payload: &Value) -> Result<(), String> {
    // A deployment names its installations its own way, if at all.
    if PROJECT_MONITOR_EVENTS.contains(&kind) {
        return match provider.monitors() {
            Some(monitors) => monitors.on_event(kind, payload).await,
            None => Ok(()),
        };
    }
    let text = |value: &Value| {
        let text = value.as_str().map(str::trim);
        text.filter(|text| !text.is_empty()).map(str::to_string)
    };
    // The installation an event is about, or the configuration's ID.
    let installation =
        text(&payload["installationId"]).or_else(|| text(&payload["configuration"]["id"]));
    let Some(installation) = installation else {
        return Ok(());
    };
    let change = match kind {
        "marketplace.invoice.overdue" => Some((
            PurchaseStatus::Active,
            PurchaseStatus::Suspended,
            "invoice-overdue",
        )),
        "marketplace.invoice.paid" => Some((
            PurchaseStatus::Suspended,
            PurchaseStatus::Active,
            "invoice-paid",
        )),
        _ => None,
    };
    if let Some((from, to, state)) = change {
        let billing = provider.billing();
        return billing
            .set_status_of_installation(&installation, from, to, state)
            .await;
    }
    match kind {
        "integration-configuration.removed" => uninstall(provider, &installation).await.map(|_| ()),
        "marketplace.member.changed" if payload["role"] == json!("NONE") => {
            match read_email(&payload["userEmail"]) {
                Some(email) => remove_member(provider, &installation, &email).await,
                None => Ok(()),
            }
        }
        "marketplace.invoice.notpaid" => {
            tracing::warn!("Vercel could not charge invoice {} of installation {installation}; it retries for 15 days before the invoice is overdue.", payload["invoiceId"]);
            Ok(())
        }
        "marketplace.invoice.refunded" => {
            tracing::info!(
                "Vercel refunded {} USD of invoice {} (installation {installation}): {}",
                payload["amount"],
                payload["invoiceId"],
                payload["reason"]
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Someone left the Vercel team: they leave its OneUptime projects (`removeMember`), as somebody
/// taken out of one in the Dashboard does. What they may do there ends at once, and with it their
/// on-call duty, what they own and how they are told of it. A project that would be left without
/// an owner keeps them, which is logged, and the others go on. Anything else that keeps a project
/// from letting them go is answered once the others are done, so that Vercel tells it again.
async fn remove_member(
    provider: &VercelProvider,
    installation: &str,
    email: &str,
) -> Result<(), String> {
    let person: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "User" WHERE "email" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(email)
    .fetch_optional(&provider.pool)
    .await
    .map_err(said)?;
    let Some(person) = person else {
        return Ok(());
    };
    let records = provider
        .records()
        .ok_or("this server has no records to take a person out of a project with")?;
    let members = find_table("TeamMember").ok_or("this server has no team members")?;
    let purchases = provider.billing().list_purchases(installation).await?;
    let projects: BTreeSet<Uuid> = purchases
        .iter()
        .filter_map(|purchase| purchase.project_id)
        .collect();
    let mut failure = None;
    for project in projects {
        let memberships = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("userId".to_string(), json!(person)),
        ]);
        let delete = DeleteBy::new(memberships, InteractionProps::root());
        match records.delete_by(members, delete).await {
            Ok(_) => {}
            Err(DbError::BadData(refusal)) => tracing::error!(
                "User {person} left the Vercel team and stays in project {project}: {refusal}"
            ),
            Err(err) => {
                failure.get_or_insert(format!(
                    "User {person} left the Vercel team and could not be taken out of project {project}: {err}"
                ));
            }
        }
    }
    // Once more for all of them: a project whose own refresh failed would let them in until
    // what is kept of their permissions runs out.
    provider
        .new_projects
        .permissions
        .refresh_all_permissions(&person.to_string())
        .await
        .map_err(said)?;
    failure.map_or(Ok(()), Err)
}
