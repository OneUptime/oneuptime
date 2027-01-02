//! OneUptime on Vercel Marketplace, as OneUptime Cloud sells it: what Vercel asks of the provider
//! API (`VercelMarketplaceProvider.ts`) with the tokens it signs, the webhooks it sends
//! (`VercelMarketplaceWebhooks.ts`), and `Marketplace:VercelBilling`
//! (`VercelMarketplaceBilling.ts`), which bills the teams and resources those routes made. The
//! effects are the rows written and the requests Vercel's API is sent.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/new_accounts.rs"]
mod new_accounts;
#[path = "support/new_project.rs"]
mod new_project;
#[path = "support/owed_mail.rs"]
mod owed_mail;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use fake_marketplace::{FakeMarketplace, Seen};
use http_body_util::BodyExt;
use new_accounts::AccountHearers;
use new_project::{unlike_one_made_in_the_dashboard, Hearers};
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::enterprise::{EnterpriseContext, EnterpriseModule};
use ou_auth::account_mail::{AccountMailer, InMemoryAccountMailer};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    authenticate_request, AuthRequestInput, AuthResolver, PgAuthResolver, PgAuthSettings,
    SubscriptionPlan, HEADER_PROJECT_ID,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::presented_keys::key_hash;
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PermissionRefresher, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor,
};
use ou_domain_core::billing_projects::ProjectBillingHooks;
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    MarketplacePlanChanges, VercelHookAccess,
};
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::marketplace::sign_vercel_webhook_payload as sign_vercel_webhook;
use ou_ee::marketplace_api::{marketplace_http_client, MARKETPLACE_HTTP_TIMEOUT};
use ou_ee::pg_billing::subscription_plans_from_env;
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::pg_marketplace::NewProjects;
use ou_ee::plan_change_notices::{OperatorSlack, RememberedPlans, SubscriptionNotices};
use ou_ee::server::OneUptimeEnterprise;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::vercel_marketplace_api::VercelMarketplaceApi;
use ou_ee::vercel_marketplace_billing::start_of_next_month;
use ou_ee::vercel_marketplace_provider::{
    build_vercel_marketplace_router, read_vercel_caller, VercelProvider,
};
use ou_ee::vercel_marketplace_sign_in::build_vercel_sign_in_router;
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_jobs::PgJobQueue;
use ou_notifications::slack::SlackClient;
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use ou_telemetry::auth::{
    authorize_before_body, AuthRefusal, AuthorizedIngest, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestSurface, DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE,
    HEADER_ONEUPTIME_TOKEN, INVALID_INGESTION_TOKEN_MESSAGE,
};
use ou_telemetry::ingestion_keys::{
    BillingDisabled, KeySecrets, PgIngestionKeys, ProjectAdmission,
};
use ou_telemetry::ManualClock;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use owed_mail::OwedMail;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const INSTALLATION: &str = "icfg_kOj2vMwbBH8cHRmFAvkGX1aP";
const ACCESS_TOKEN: &str = "vercel-access-token-for-the-team";
const SECRET: &str = "the server's ENCRYPTION_SECRET";
const CLIENT_SECRET: &str = "the integration's client secret";

/// A DER element: its content, and what follows it.
fn der(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let first = usize::from(*data.get(1)?);
    let (start, length) = if first < 0x80 {
        (2, first)
    } else {
        let bytes = data.get(2..2 + (first & 0x7f))?;
        let length = bytes
            .iter()
            .fold(0, |length, byte| (length << 8) | usize::from(*byte));
        (2 + bytes.len(), length)
    };
    Some((
        data.get(start..start + length)?,
        data.get(start + length..)?,
    ))
}

/// What Vercel signs its tokens with, and the key set it publishes.
struct Signer {
    key: RsaKeyPair,
    key_set: Value,
}

impl Signer {
    fn new() -> Fallible<Self> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let public = key.public_key().as_der()?;
        let (outer, _) = der(public.as_ref()).ok_or("a public key")?;
        let (_, rest) = der(outer).ok_or("its algorithm")?;
        let (bits, _) = der(rest).ok_or("its bits")?;
        let (numbers, _) = der(&bits[1..]).ok_or("its numbers")?;
        let (modulus, rest) = der(numbers).ok_or("a modulus")?;
        let (exponent, _) = der(rest).ok_or("an exponent")?;
        let encoded = |number: &[u8]| {
            let start = number.iter().position(|byte| *byte != 0).unwrap_or(0);
            URL_SAFE_NO_PAD.encode(&number[start..])
        };
        Ok(Self {
            key_set: json!({ "keys": [{ "kty": "RSA", "kid": "vercel", "alg": "RS256",
                                         "n": encoded(modulus), "e": encoded(exponent) }] }),
            key: RsaKeyPair::from_pkcs8(key.as_der()?.as_ref())?,
        })
    }

    fn sign(&self, claims: &Value) -> Fallible<String> {
        let head = json!({ "alg": "RS256", "kid": "vercel" }).to_string();
        let signed = [head, claims.to_string()].map(|part| URL_SAFE_NO_PAD.encode(part));
        let signed = signed.join(".");
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )?;
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// The claims of a call Vercel makes on its own for the installation: a system token's.
fn vercels_own() -> Value {
    json!({
        "iss": "https://marketplace.vercel.com",
        "aud": "oac_oneuptime",
        "exp": (Utc::now() + ChronoDuration::minutes(5)).timestamp(),
        "type": "access_token",
        "sub": "account:7cb1a6d3",
        "account_id": "7cb1a6d3",
        "installation_id": INSTALLATION,
    })
}

/// The claims of a call made for Ada, an admin of the team.
fn adas() -> Value {
    let mut claims = vercels_own();
    claims["sub"] = json!("account:7cb1a6d3:user:0f3c9b");
    claims["user_id"] = json!("0f3c9b");
    claims["user_role"] = json!("ADMIN");
    claims["user_email"] = json!("Ada@Acme.test");
    claims["user_email_verified"] = json!(true);
    claims["user_name"] = json!("Ada Lovelace");
    claims
}

/// `claims` with `key` changed, or left out for `null`.
fn with(mut claims: Value, key: &str, value: Value) -> Value {
    match value {
        Value::Null => {
            claims.as_object_mut().map(|claims| claims.remove(key));
        }
        value => claims[key] = value,
    }
    claims
}

/// OneUptime Cloud, which sells through Vercel.
fn settings() -> Vec<(&'static str, &'static str)> {
    vec![
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.com"),
        ("HTTP_PROTOCOL", "https"),
        ("ENCRYPTION_SECRET", SECRET),
        ("VERCEL_MARKETPLACE_CLIENT_ID", "oac_oneuptime"),
        ("VERCEL_MARKETPLACE_CLIENT_SECRET", CLIENT_SECRET),
        (
            "SUBSCRIPTION_PLAN_BASIC",
            "Free,price_free_monthly,price_free_yearly,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_monthly,price_growth_yearly,22,264,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_monthly,price_scale_yearly,99,1188,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,price_enterprise_monthly,price_enterprise_yearly,-1,-1,4,14",
        ),
    ]
}

/// What a server with `settings` checks requests with.
fn access_checks(pool: &PgPool, settings: &[(&str, &str)]) -> PgAuthResolver {
    let settings = settings.iter();
    let plans = SubscriptionPlan::from_env(
        settings.map(|(name, value)| (name.to_string(), value.to_string())),
    );
    let auth = PgAuthSettings {
        encryption_secret: Some(SECRET.to_string()),
        billing_enabled: true,
        subscription_plans: plans,
        ..PgAuthSettings::default()
    };
    let key = TokenSigningKey::from_encryption_secret(Some(SECRET));
    PgAuthResolver::with_signing_key(pool.clone(), auth, key.active_key().to_string())
}

/// The plan `checks` hold a project's next request to, and whether they refuse it as unpaid.
async fn standing(checks: &PgAuthResolver, project: &Value) -> Fallible<(PlanType, bool)> {
    let project = project.as_str().ok_or("a project")?;
    let project = checks.get_project(project).await?.ok_or("the project")?;
    let plan = project.current_plan.ok_or("a plan")?;
    Ok((plan, project.is_subscription_unpaid))
}

struct Cloud {
    pool: PgPool,
    vercel: FakeMarketplace,
    /// The channel where the people who run the server read of subscriptions.
    slack: FakeMarketplace,
    /// Who hears of a new project, and the product's analytics.
    hearers: Hearers,
    /// What a project's owners are owed, and their mail.
    owed: OwedMail,
    access: Arc<PgAuthResolver>,
    signer: Signer,
    router: Router,
    provider: Arc<VercelProvider>,
    /// Where the stand-ins for Vercel's keys and its API are.
    vercel_at: (String, String),
    semaphore: Arc<Semaphore>,
    executor: EnterpriseJobExecutor,
}

impl Cloud {
    async fn new(pool: &PgPool) -> Fallible<Self> {
        Self::with(pool, &settings()).await
    }

    async fn with(pool: &PgPool, settings: &[(&'static str, &'static str)]) -> Fallible<Self> {
        Self::made(pool, settings, Arc::new(Semaphore::in_process()), None).await
    }

    /// A server with `settings`, whose locks are `semaphore`'s, calling Vercel's API at
    /// `vercel_api` (the stand-in's when `None`).
    async fn made(
        pool: &PgPool,
        settings: &[(&'static str, &'static str)],
        semaphore: Arc<Semaphore>,
        vercel_api: Option<String>,
    ) -> Fallible<Self> {
        Self::built(pool, settings, semaphore, vercel_api, false).await
    }

    /// OneUptime Cloud with its records, every table's hooks and all, as a server has them:
    /// what a resource's status page is made through.
    async fn with_records(
        pool: &PgPool,
        settings: &[(&'static str, &'static str)],
    ) -> Fallible<Self> {
        let semaphore = Arc::new(Semaphore::in_process());
        Self::built(pool, settings, semaphore, None, true).await
    }

    async fn built(
        pool: &PgPool,
        settings: &[(&'static str, &'static str)],
        semaphore: Arc<Semaphore>,
        vercel_api: Option<String>,
        has_records: bool,
    ) -> Fallible<Self> {
        ou_testkit::trace_everything();
        let env = EnvSource::from_pairs(settings.iter().copied());
        let signer = Signer::new()?;
        let keys = FakeMarketplace::default();
        // Read by this server, and by one put together beside it.
        keys.answer_json(200, signer.key_set.clone());
        keys.answer_json(200, signer.key_set.clone());
        let keys = keys.serve().await?;
        let vercel = FakeMarketplace::default();
        let vercel_at = vercel_api.unwrap_or(vercel.serve().await?);
        let slack = FakeMarketplace::default();
        let access = Arc::new(access_checks(pool, settings));
        let plans = RememberedPlans::default();
        plans.kept_by(access.clone());
        let notices = SubscriptionNotices {
            cache: None,
            operator_slack: Some(OperatorSlack {
                webhook: slack.serve().await?,
                client: SlackClient::new("https://slack.test/api", false),
            }),
            plans,
        };
        let plan_changes = BillingHookRuntimeCell::new(BillingHookRuntime {
            is_billing_enabled: true,
            pool: Some(pool.clone()),
            plans: subscription_plans_from_env(&env),
            notices: notices.clone(),
            ..BillingHookRuntime::default()
        });
        let owed = OwedMail::new(pool, &env);
        let hearers = Hearers::default();
        let provider = VercelProvider::from_env(
            pool.clone(),
            &env,
            Arc::clone(&semaphore),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_vercel_at(&keys, &vercel_at)
        .telling(notices)
        .telling_plan_changes(
            Arc::new(MarketplacePlanChanges::new(Arc::new(plan_changes))),
            hearers.analytics().await?,
        );
        let provider = if has_records {
            provider.with_records(hearers.told_by(&env, pool, &access).await?)
        } else {
            provider
        };
        assert!(!format!("{provider:?}").contains(CLIENT_SECRET));
        let provider = Arc::new(provider);
        let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let license = Arc::new(LicenseProvider::new(
            Arc::new(PgLicenseStore::from_env(pool.clone(), &env)),
            TrustedLicenseKeyRing::empty(),
        ));
        let sessions = PgSessionLengthStore::new(pool.clone());
        let recorder =
            PgAuditLogRecorder::new(pool.clone(), clickhouse.clone(), Arc::clone(&license), true);
        let context = EnterpriseJobContext::new(
            pool.clone(),
            None,
            env,
            license,
            Arc::new(SessionLengthProvider::new(Arc::new(sessions))),
            Arc::new(recorder),
            Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
            None,
        )
        .with_semaphore(Arc::clone(&semaphore))
        .with_vercel_marketplace_api(VercelMarketplaceApi::new(http).with_base_url(&vercel_at));
        Ok(Self {
            pool: pool.clone(),
            vercel,
            slack,
            hearers,
            owed,
            access,
            signer,
            router: build_vercel_marketplace_router(Arc::clone(&provider)),
            provider,
            vercel_at: (keys, vercel_at),
            semaphore,
            executor: EnterpriseJobExecutor::new(Arc::new(context)),
        })
    }

    /// A call Vercel makes, with the token of `claims`.
    async fn call(
        &self,
        claims: &Value,
        method: Method,
        path: &str,
        body: Value,
    ) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/marketplace/vercel/v1/{path}"))
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.signer.sign(claims)?),
            )
            .header("idempotency-key", body["key"].as_str().unwrap_or_default())
            .body(Body::from(body.to_string()))?;
        self.send(request).await
    }

    async fn send(&self, request: Request<Body>) -> Fallible<(StatusCode, Value)> {
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes).unwrap_or_default()))
    }

    /// A webhook Vercel sends, signed with the integration's secret.
    async fn webhook(&self, kind: &str, payload: Value) -> Fallible<StatusCode> {
        let body = json!({ "id": "evt_1", "type": kind, "payload": payload }).to_string();
        let signature = sign_vercel_webhook(body.as_bytes(), CLIENT_SECRET)?;
        Ok(self.deliver(&signature, body).await?.0)
    }

    async fn deliver(&self, signature: &str, body: String) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/marketplace/vercel/webhook")
            .header("x-vercel-signature", signature)
            .body(Body::from(body))?;
        self.send(request).await
    }

    /// The team installs OneUptime.
    async fn install(&self) -> TestResult {
        let path = format!("installations/{INSTALLATION}");
        let body = json!({
            "scopes": ["read:project", ""],
            "acceptedPolicies": { "privacy": "2026-12-01T00:00:00Z" },
            "credentials": { "access_token": ACCESS_TOKEN, "token_type": "Bearer" },
            "account": {
                "name": "Acme",
                "url": "https://vercel.com/acme",
                "contact": { "email": "Billing@Acme.test", "name": "Acme's billing" },
            },
        });
        let (status, answer) = self.call(&adas(), Method::PUT, &path, body).await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        Ok(())
    }

    /// Ada adds a resource called `name`; the call's idempotency key is `key`.
    async fn add(&self, name: &str, key: &str) -> Fallible<Value> {
        let metadata =
            json!({ "createStatusPage": false, "monitorProductionDomains": "true", "x": 1 });
        self.add_with(name, key, metadata).await
    }

    /// The same, with the resource's settings `metadata`.
    async fn add_with(&self, name: &str, key: &str, metadata: Value) -> Fallible<Value> {
        let body = json!({
            "name": name,
            "productId": "iap_oneuptime",
            "billingPlanId": "growth",
            "metadata": metadata,
            "key": key,
        });
        let path = format!("installations/{INSTALLATION}/resources");
        let (status, answer) = self.call(&adas(), Method::POST, &path, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    /// One run of a job.
    async fn run(&self, job: &str) -> Fallible<JobExecutionResult> {
        self.run_until(job, JobDeadline::none()).await
    }

    async fn run_until(&self, job: &str, deadline: JobDeadline) -> Fallible<JobExecutionResult> {
        let spec = enterprise_job_catalog()
            .iter()
            .find(|spec| spec.name == job)
            .ok_or("the job")?;
        let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), deadline);
        let result = self.executor.execute(spec, &context).await?;
        // What an error stopped fails the run once the others are done.
        if let Some(failure) = context.report.into_failure() {
            return Err(failure.into());
        }
        Ok(result)
    }

    /// The requests Vercel's API was sent since this was last asked.
    fn asked(&self) -> Vec<Seen> {
        let seen = self.vercel.seen();
        self.vercel.clear();
        seen
    }

    /// A row, as JSON.
    async fn row(&self, table: &str, condition: &str) -> Fallible<Value> {
        let sql = format!(r#"SELECT to_jsonb(t) FROM "{table}" t WHERE {condition}"#);
        let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.unwrap_or_default())
    }

    async fn installation(&self) -> Fallible<Value> {
        let named = format!(r#""installationId" = '{INSTALLATION}'"#);
        self.row("VercelMarketplaceInstallation", &named).await
    }

    async fn purchase(&self, resource: &Value) -> Fallible<Value> {
        let id = resource["id"].as_str().ok_or("a resource ID")?;
        let named = format!(r#""externalSubscriptionId" = '{id}'"#);
        self.row("MarketplaceSubscription", &named).await
    }

    async fn change(&self, sql: &'static str) -> TestResult {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }

    /// Writes down an hour's usage of the resource ending at `end`, as the hourly report does.
    async fn report(&self, resource: &Value, end: DateTime<Utc>, breakdown: Value) -> TestResult {
        let purchase = self.purchase(resource).await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceUsageReport" (_id, version, "marketplaceSubscriptionId",
                   "projectId", "marketplace", "periodStart", "periodEnd", quantity, breakdown,
                   status, attempts, "reportedAt", "createdByActorType")
               VALUES ($1, 1, $2::uuid, $3::uuid, 'Vercel', $4, $5, $6, $7, 'Reported', 1, NOW(),
                       'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(purchase["_id"].as_str())
        .bind(purchase["projectId"].as_str())
        .bind(end - ChronoDuration::hours(1))
        .bind(end)
        .bind(
            breakdown["units"]
                .as_i64()
                .and_then(|units| i32::try_from(units).ok()),
        )
        .bind(breakdown)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// One of the installation's servers that take telemetry: it goes by what it read of a key for as
/// long as its clock says, and hears what other servers changed where `Cloud`'s records tell it.
struct Ingest {
    keys: PgIngestionKeys,
    clock: Arc<ManualClock>,
}

impl Ingest {
    fn beside(cloud: &Cloud) -> Self {
        let clock = ManualClock::new();
        let admission =
            ProjectAdmission::new(cloud.pool.clone(), Arc::new(BillingDisabled), clock.clone());
        let heard_from: Arc<dyn CacheBackend> = cloud.hearers.cache.clone();
        let keys = PgIngestionKeys::new(
            cloud.pool.clone(),
            KeySecrets::new(SECRET, None),
            Some(heard_from),
            None,
            Arc::new(admission),
            clock.clone(),
        );
        Self { keys, clock }
    }

    /// The project that what is sent with `key` at `now` arrives in, or why it is refused: the
    /// same for the traces of an OpenTelemetry SDK as for a log drain.
    async fn takes(&self, key: &str, now: DateTime<Utc>) -> Fallible<Result<String, String>> {
        let mut headers = HeaderMap::new();
        headers.insert(HEADER_ONEUPTIME_TOKEN, HeaderValue::from_str(key)?);
        let (limiter, shedder) = (InMemoryRpmLimiter::new(), InMemoryQueueShedder::new());
        let send = |to| authorize_before_body(&headers, to, &self.keys, &limiter, &shedder, now);
        let answer = |taken: Result<AuthorizedIngest, AuthRefusal>| match taken {
            Ok(taken) => Ok(taken.policy.project_id),
            Err(refusal) => Err(refusal.message),
        };
        let traces = answer(send(TelemetryIngestSurface::OtelTraces).await);
        let logs = answer(send(TelemetryIngestSurface::VercelLogDrain).await);
        assert_eq!(traces, logs);
        Ok(traces)
    }
}

/// The value of a resource's secret `name`, as the Vercel projects connected to it get it.
fn secret(resource: &Value, name: &str) -> Option<String> {
    let secrets = resource["secrets"].as_array()?;
    let found = secrets
        .iter()
        .find(|secret| secret["name"] == json!(name))?;
    found["value"].as_str().map(str::to_string)
}

/// The key a resource's Vercel projects send their telemetry with.
fn key_of(resource: &Value) -> Fallible<String> {
    secret(resource, "ONEUPTIME_TELEMETRY_INGESTION_KEY").ok_or_else(|| "a key".into())
}

/// The first moment of this month.
fn this_month() -> DateTime<Utc> {
    start_of_month(Utc::now())
}

fn start_of_month(at: DateTime<Utc>) -> DateTime<Utc> {
    let start = Utc.with_ymd_and_hms(at.year(), at.month(), 1, 0, 0, 0);
    start.single().unwrap_or(at)
}

#[tokio::test]
async fn a_team_that_installs_is_kept_with_its_token_and_who_to_contact() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let kept = cloud.installation().await?;
    for (column, value) in [
        ("status", json!("Active")),
        ("vercelAccountId", json!("7cb1a6d3")),
        ("tokenType", json!("Bearer")),
        ("scopes", json!(["read:project"])),
        (
            "acceptedPolicies",
            json!({ "privacy": "2026-12-01T00:00:00Z" }),
        ),
        ("accountName", json!("Acme")),
        ("accountUrl", json!("https://vercel.com/acme")),
        ("contactEmail", json!("billing@acme.test")),
        ("contactName", json!("Acme's billing")),
    ] {
        assert_eq!(kept[column], value, "{column}");
    }
    let token = kept["accessToken"].as_str().ok_or("a token")?;
    assert_ne!(token, ACCESS_TOKEN, "encrypted at rest");
    assert_eq!(
        ou_crypto::decrypt_strict(token, SECRET).ok_or("not encrypted with this secret")?,
        ACCESS_TOKEN
    );

    // Vercel brings it up to date: what it leaves out is cleared.
    let path = format!("installations/{INSTALLATION}");
    let body = json!({ "credentials": { "access_token": "a-new-token" },
                        "account": { "contact": { "email": "not an address" } } });
    let (status, _) = cloud.call(&vercels_own(), Method::PUT, &path, body).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let kept = cloud.installation().await?;
    let token = kept["accessToken"].as_str().ok_or("a token")?;
    assert_eq!(
        ou_crypto::decrypt_strict(token, SECRET).ok_or("not encrypted with this secret")?,
        "a-new-token"
    );
    assert_eq!(kept["scopes"], json!([]));
    assert_eq!(kept["acceptedPolicies"], json!({}));
    for cleared in ["accountName", "accountUrl", "contactEmail", "contactName"] {
        assert_eq!(kept[cleared], Value::Null, "{cleared}");
    }
    for method in [Method::GET, Method::PATCH] {
        let answered = cloud.call(&vercels_own(), method, &path, json!({})).await?;
        assert_eq!(answered, (StatusCode::OK, json!({})));
    }
    let plans = format!("{path}/plans");
    let answered = cloud
        .call(&vercels_own(), Method::GET, &plans, json!({}))
        .await?;
    assert_eq!(answered, (StatusCode::OK, json!({ "plans": [] })));

    // Without a token there is nothing to call Vercel with.
    let (status, answer) = cloud.call(&adas(), Method::PUT, &path, json!([1])).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        json!({ "code": "validation_error", "message": "credentials.access_token is required.",
                 "fields": [{ "key": "credentials", "message": "An access token is required." }] })
    );
    // One that is uninstalled is not installed again by it.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET status = 'Deleted'"#)
        .await?;
    let body = json!({ "credentials": { "access_token": "one more" } });
    let (status, answer) = cloud.call(&adas(), Method::PUT, &path, body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer["error"]["user"]["message"],
        json!("OneUptime was uninstalled from this team. Install it again from the Vercel Marketplace.")
    );
    Ok(())
}

#[tokio::test]
async fn only_vercel_is_answered_and_only_about_the_installation_its_token_names() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let resource = cloud.add("Shop", "").await?;
    let resource = resource["id"].as_str().ok_or("an ID")?;
    let of = |installation: &str| {
        let own = format!("installations/{installation}");
        vec![
            (Method::PUT, own.clone()),
            (Method::GET, own.clone()),
            (Method::PATCH, own.clone()),
            (Method::DELETE, own.clone()),
            (Method::GET, format!("{own}/plans")),
            (Method::POST, format!("{own}/resources")),
            (Method::GET, format!("{own}/resources/{resource}")),
            (Method::PATCH, format!("{own}/resources/{resource}")),
            (Method::DELETE, format!("{own}/resources/{resource}")),
            (Method::GET, format!("{own}/resources/{resource}/plans")),
            (
                Method::POST,
                format!("{own}/resources/{resource}/secrets/rotate"),
            ),
        ]
    };
    // Another team's token, for this team's installation.
    let another = with(adas(), "installation_id", json!("icfg_another"));
    let nobodys = with(adas(), "installation_id", Value::Null);
    for claims in [&another, &nobodys] {
        for (method, path) in of(INSTALLATION) {
            let (status, answer) = cloud.call(claims, method, &path, json!({})).await?;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
            assert_eq!(
                answer["error"]["message"],
                json!("The token is not for this installation."),
                "{path}"
            );
        }
    }
    // A resource of another installation is not found through one's own.
    sqlx::query(
        r#"INSERT INTO "VercelMarketplaceInstallation" (version, "installationId", status)
           VALUES (1, 'icfg_another', 'Active')"#,
    )
    .execute(&pool)
    .await?;
    for (method, path) in of("icfg_another").into_iter().skip(6) {
        let body = json!({ "name": "Mine now" });
        let (status, _) = cloud.call(&another, method.clone(), &path, body).await?;
        let expected = match method {
            // Already gone, as far as this installation goes.
            Method::DELETE => StatusCode::NO_CONTENT,
            _ => StatusCode::NOT_FOUND,
        };
        assert_eq!(status, expected, "{path}");
    }
    let kept = cloud.add("Another shop", "").await?;
    assert_ne!(
        kept["id"],
        json!(resource),
        "each call without a key adds one"
    );

    // Who may not: a member with a read-only role; Vercel itself, where a person is needed.
    let viewer = with(adas(), "user_role", json!("USER"));
    let before_token: String = sqlx::query_scalar(
        r#"SELECT "accessToken" FROM "VercelMarketplaceInstallation" WHERE "installationId" = $1"#,
    )
    .bind(INSTALLATION)
    .fetch_one(&pool)
    .await?;
    let own = of(INSTALLATION);
    for at in [0, 3, 5, 7, 8, 10] {
        let (method, path) = own[at].clone();
        let body = if at == 0 {
            json!({
                "credentials": { "access_token": "attacker_token", "token_type": "Bearer" },
                "scopes": ["read-write"],
            })
        } else {
            json!({})
        };
        let (status, answer) = cloud.call(&viewer, method, &path, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            answer["error"]["user"]["message"],
            json!("Only an owner or member of the Vercel team can do this.")
        );
    }
    let after_token: String = sqlx::query_scalar(
        r#"SELECT "accessToken" FROM "VercelMarketplaceInstallation" WHERE "installationId" = $1"#,
    )
    .bind(INSTALLATION)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_token, before_token);
    for at in [5, 7] {
        let (method, path) = own[at].clone();
        let (status, answer) = cloud.call(&vercels_own(), method, &path, json!({})).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            answer["error"]["message"],
            json!("This call needs a user token.")
        );
    }

    // Tokens that are not Vercel's, or not for a call.
    let products = "products/oneuptime/plans";
    for (claims, message) in [
        (
            with(adas(), "aud", json!("oac_another")),
            "The request could not be authenticated.",
        ),
        (
            with(adas(), "type", json!("id_token")),
            r#"The token is "id_token", not access_token."#,
        ),
        (
            with(adas(), "user_role", json!("OWNER")),
            "The token names no role for its user.",
        ),
        (
            with(adas(), "user_id", Value::Null),
            "The token names no Vercel user.",
        ),
        (
            with(adas(), "account_id", json!(" ")),
            "The token names no Vercel account.",
        ),
    ] {
        let (status, answer) = cloud
            .call(&claims, Method::GET, products, json!({}))
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            answer["error"],
            json!({ "code": "forbidden", "message": message })
        );
    }
    let bare = Request::builder().uri(format!("/marketplace/vercel/v1/{products}"));
    let (status, answer) = cloud.send(bare.body(Body::empty())?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        answer["error"]["message"],
        json!("The request carries no Vercel token.")
    );

    // A server that does not sell through Vercel.
    let mut not_set_up = settings();
    not_set_up.retain(|(name, _)| *name != "VERCEL_MARKETPLACE_CLIENT_SECRET");
    let mut not_cloud = settings();
    not_cloud.retain(|(name, _)| *name != "BILLING_ENABLED");
    for settings in [not_set_up, not_cloud] {
        let elsewhere = Cloud::with(&pool, &settings).await?;
        let (status, _) = elsewhere
            .call(&adas(), Method::GET, products, json!({}))
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let delivered = elsewhere
            .webhook("marketplace.invoice.paid", json!({}))
            .await?;
        assert_eq!(delivered, StatusCode::NOT_FOUND);
        let skipped = elsewhere.run("Marketplace:VercelBilling").await?;
        assert_eq!(skipped.records_processed, 0);
        assert!(elsewhere.asked().is_empty());
    }
    Ok(())
}

#[test]
fn a_token_names_a_person_or_vercel_itself() -> TestResult {
    let caller = read_vercel_caller(&vercels_own())?;
    assert_eq!(caller.person, None);
    assert_eq!(caller.installation_id.as_deref(), Some(INSTALLATION));
    let ada = read_vercel_caller(&adas())?.person.ok_or("a person")?;
    assert_eq!(ada.email.as_deref(), Some("ada@acme.test"));
    assert!(ada.is_admin && ada.is_email_verified);
    // A token that does not say what it is is read as an access token.
    let untyped = read_vercel_caller(&with(vercels_own(), "type", Value::Null))?;
    assert_eq!(untyped.installation_id.as_deref(), Some(INSTALLATION));
    // An older claim for the same thing, and one that says no.
    let older = with(adas(), "user_email_verified", Value::Null);
    let older = with(older, "email_verified", json!(true));
    let unverified = with(adas(), "user_email_verified", json!("true"));
    for (claims, verified) in [(older, true), (unverified, false)] {
        let person = read_vercel_caller(&claims)?.person.ok_or("a person")?;
        assert_eq!(person.is_email_verified, verified);
    }
    // A subject that names a person is one, whatever else is missing.
    for (subject, is_person) in [
        ("account:7cb1a6d3:user:0f3c9b", true),
        ("account:7cb1a6d3:user:", false),
        ("account::user:0f", false),
        ("account:zz:user:0f", false),
        ("user:0f", false),
    ] {
        let claims = with(vercels_own(), "sub", json!(subject));
        assert_eq!(read_vercel_caller(&claims).is_err(), is_person, "{subject}");
    }
    Ok(())
}

#[tokio::test]
async fn a_resource_is_a_project_of_its_own_with_the_secrets_its_projects_send_with() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let (status, listed) = cloud
        .call(
            &vercels_own(),
            Method::GET,
            "products/oneuptime/plans",
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let plans = listed["plans"].as_array().ok_or("plans")?;
    // Cheapest first, without the one priced by agreement.
    let ids: Vec<&Value> = plans.iter().map(|plan| &plan["id"]).collect();
    assert_eq!(ids, ["free", "growth", "scale"]);
    assert_eq!(plans[0]["cost"], json!("Usage only"));
    assert_eq!(plans[0]["details"][0]["value"], json!("No per-user price"));
    assert_eq!(plans[0]["details"].as_array().map(Vec::len), Some(4));
    assert_eq!(
        plans[1],
        json!({
            "id": "growth",
            "type": "subscription",
            "scope": "resource",
            "name": "Growth",
            "description": "OneUptime's Growth plan: $22 per user per month, plus monitors and telemetry as you use them.",
            "paymentMethodRequired": true,
            "cost": "$22/user/month + usage",
            "details": [
                { "label": "Users", "value": "$22 per user per month" },
                { "label": "Active monitors", "value": "$1 per monitor per month" },
                { "label": "Logs, traces and metrics", "value": "$0.10 per GB, kept 15 days" },
                { "label": "Session replay", "value": "$2 per GB" },
                { "label": "Free trial", "value": "14 days of the plan and its usage" },
            ],
        })
    );

    let resource = cloud.add(" Acme Shop ", "key-1").await?;
    for (field, value) in [
        ("productId", json!("iap_oneuptime")),
        ("name", json!("Acme Shop")),
        ("status", json!("ready")),
        (
            "metadata",
            json!({ "createStatusPage": false, "monitorProductionDomains": true }),
        ),
        ("billingPlan", plans[1].clone()),
    ] {
        assert_eq!(resource[field], value, "{field}");
    }
    let purchase = cloud.purchase(&resource).await?;
    // The people who run the server read of the new subscription (#17389).
    let told = cloud.slack.slack_texts(1).await;
    let plan = "*Plan:* Growth\n*Subscription Status:* active";
    let is_told =
        |text: &String| text.contains("*Project Name:* Acme Shop") && text.ends_with(plan);
    assert!(told.len() == 1 && told.iter().all(is_told), "{told:?}");
    for (column, value) in [
        ("marketplace", json!("Vercel")),
        ("externalCustomerId", json!(INSTALLATION)),
        ("externalOfferId", json!("iap_oneuptime")),
        ("externalPlanId", json!("growth")),
        ("purchaserEmail", json!("ada@acme.test")),
        ("status", json!("Active")),
        ("isUsageMetered", json!(true)),
    ] {
        assert_eq!(purchase[column], value, "{column}");
    }
    assert!(
        purchase["usageReportedUntil"].is_string(),
        "it is billed from now on"
    );
    // Ada, who had no account, has one, and owns the project.
    let ada = cloud.row("User", "email = 'ada@acme.test'").await?;
    assert_eq!(ada["name"], json!("Ada Lovelace"));
    assert_eq!(ada["isEmailVerified"], json!(true));
    let project_is = format!(
        "_id = '{}'",
        purchase["projectId"].as_str().ok_or("a project")?
    );
    let project = cloud.row("Project", &project_is).await?;
    for (column, value) in [
        ("name", json!("Acme Shop")),
        ("billingMarketplace", json!("Vercel")),
        ("paymentProviderPlanId", json!("price_growth_monthly")),
        ("planName", json!("Growth")),
        ("paymentProviderSubscriptionStatus", json!("active")),
        ("createdByUserId", ada["_id"].clone()),
    ] {
        assert_eq!(project[column], value, "{column}");
    }
    assert!(project["trialEndsAt"].is_string(), "14 days of the plan");
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" m JOIN "Team" t ON t._id = m."teamId"
           WHERE t.name = 'Owners' AND m."projectId"::text = $1 AND m."userId"::text = $2"#,
    )
    .bind(project["_id"].as_str())
    .bind(ada["_id"].as_str())
    .fetch_one(&pool)
    .await?;
    assert_eq!(owners, 1);
    // The project starts with what every new project has (#14486).
    for (table, least) in [("Team", 3_i64), ("IncidentState", 3), ("MonitorStatus", 2)] {
        let sql = format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId"::text = $1 AND "deletedAt" IS NULL"#
        );
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project["_id"].as_str())
            .fetch_one(&pool)
            .await?;
        assert!(count >= least, "{table}: {count}");
    }

    // Its secrets are what any OpenTelemetry SDK reads, and the ingest finds the project by.
    let key = key_of(&resource)?;
    assert_eq!(
        secret(&resource, "OTEL_EXPORTER_OTLP_ENDPOINT").as_deref(),
        Some("https://oneuptime.com/otlp")
    );
    assert_eq!(
        secret(&resource, "OTEL_EXPORTER_OTLP_HEADERS"),
        Some(format!("x-oneuptime-token={key}"))
    );
    assert_eq!(
        secret(&resource, "OTEL_EXPORTER_OTLP_PROTOCOL").as_deref(),
        Some("http/protobuf")
    );
    let project = purchase["projectId"].as_str().ok_or("a project")?;
    let its_project: Result<String, String> = Ok(project.to_string());
    let taken = Ingest::beside(&cloud).takes(&key, Utc::now()).await?;
    assert_eq!(taken, its_project);

    // Sent again for want of an answer, it is the same resource; with another key, another one.
    let again = cloud.add("Acme Shop", "key-1").await?;
    assert_eq!(again, resource);
    let second = cloud.add("Acme Blog", "key-2").await?;
    assert_ne!(second["id"], resource["id"]);
    // Ada keeps her account.
    let people: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(people, 1);

    // New secrets, the old key working two hours more; then none at once.
    let path = format!(
        "installations/{INSTALLATION}/resources/{}",
        resource["id"].as_str().unwrap_or_default()
    );
    let rotate = format!("{path}/secrets/rotate");
    let body = json!({ "delayOldSecretsExpirationHours": 2 });
    let (status, rotated) = cloud
        .call(&vercels_own(), Method::POST, &rotate, body)
        .await?;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["sync"], json!(true));
    let new_key = key_of(&rotated)?;
    assert_ne!(new_key, key);
    let ingest = Ingest::beside(&cloud);
    let minutes_on = |minutes| Utc::now() + ChronoDuration::minutes(minutes);
    for (sent, at, answer) in [
        (&new_key, minutes_on(0), its_project.clone()),
        (&key, minutes_on(119), its_project.clone()),
        (
            &key,
            minutes_on(121),
            Err(EXPIRED_INGESTION_KEY_MESSAGE.to_string()),
        ),
    ] {
        assert_eq!(ingest.takes(sent, at).await?, answer);
    }
    let (status, rotated) = cloud
        .call(&adas(), Method::POST, &rotate, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let refused = Ingest::beside(&cloud).takes(&new_key, Utc::now()).await?;
    assert_eq!(refused, Err(DISABLED_INGESTION_KEY_MESSAGE.to_string()));

    // A resource that does not say which key it has gets new secrets too, and no key stops.
    let former = key_of(&rotated)?;
    cloud
        .change(
            r#"UPDATE "MarketplaceSubscription"
               SET details = details - 'telemetryIngestionKeyId'"#,
        )
        .await?;
    let (status, rotated) = cloud
        .call(&adas(), Method::POST, &rotate, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    let ingest = Ingest::beside(&cloud);
    for key in [&former, &key_of(&rotated)?] {
        assert_eq!(ingest.takes(key, Utc::now()).await?, its_project);
    }

    // Renamed, its settings changed and moved to another plan, in Vercel: here too.
    let body = json!({ "name": "Acme Store", "billingPlanId": "free",
                        "metadata": { "createStatusPage": true } });
    let (status, updated) = cloud.call(&adas(), Method::PATCH, &path, body).await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], json!("Acme Store"));
    assert_eq!(updated["billingPlan"]["id"], json!("free"));
    assert_eq!(
        updated["metadata"],
        json!({ "createStatusPage": true, "monitorProductionDomains": true })
    );
    let project = cloud.row("Project", &project_is).await?;
    assert_eq!(project["name"], json!("Acme Store"));
    assert_eq!(project["planName"], json!("Free"));
    assert_eq!(
        project["paymentProviderPlanId"],
        json!("price_free_monthly")
    );
    // Nothing named: nothing changed.
    let (status, same) = cloud.call(&adas(), Method::PATCH, &path, json!({})).await?;
    assert_eq!((status, &same), (StatusCode::OK, &updated));
    let (_, read) = cloud
        .call(&vercels_own(), Method::GET, &path, json!({}))
        .await?;
    assert_eq!(read, updated);
    let (_, plans) = cloud
        .call(
            &vercels_own(),
            Method::GET,
            &format!("{path}/plans"),
            json!({}),
        )
        .await?;
    assert_eq!(plans, listed);
    for (body, field) in [
        (json!({ "name": " " }), "name"),
        (json!({ "name": "x".repeat(101) }), "name"),
        (json!({ "billingPlanId": "enterprise" }), "billingPlanId"),
    ] {
        let (status, refused) = cloud.call(&adas(), Method::PATCH, &path, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refused["error"]["fields"][0]["key"], json!(field));
    }

    // Deleted in Vercel: its project goes, and what it used is billed first.
    for _ in 0..2 {
        let (status, _) = cloud
            .call(&vercels_own(), Method::DELETE, &path, json!({}))
            .await?;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(cloud.row("Project", &project_is).await?, Value::Null);
    let purchase = cloud.purchase(&resource).await?;
    assert_eq!(purchase["status"], json!("Cancelled"));
    assert_eq!(purchase["externalState"], json!("deleted"));
    assert_eq!(purchase["projectId"], Value::Null);
    let (_, read) = cloud
        .call(&vercels_own(), Method::GET, &path, json!({}))
        .await?;
    assert_eq!(read["status"], json!("uninstalled"));
    for (method, path) in [(Method::PATCH, &path), (Method::POST, &rotate)] {
        let (status, _) = cloud.call(&adas(), method, path, json!({})).await?;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    Ok(())
}

/// A resource's project is the one the person who adds it would have got in the Dashboard, billed
/// by Vercel: with every setting and record it starts with, and who made it. The people who run
/// the server and the product's analytics hear of it once, though Vercel may send the resource
/// again. A name another project of that person has is an error of the form's field, and a
/// resource that cannot be kept leaves no project (#17643).
#[tokio::test]
async fn a_resources_project_starts_as_one_made_in_the_dashboard() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut cloud = Cloud::with_records(&pool, &settings()).await?;
    let server = Server::beside(&cloud).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "key-1").await?;
    assert_eq!(cloud.add("Shop", "key-1").await?["id"], shop["id"]);
    let project = cloud.purchase(&shop).await?["projectId"].clone();
    let bought = project.as_str().ok_or("a project")?;
    let of_the_purchase = ["MarketplaceSubscription", "TelemetryIngestionKey"];
    let unlike = |project: Uuid| {
        unlike_one_made_in_the_dashboard(&server.records, &pool, project, &of_the_purchase)
    };
    assert_eq!(unlike(bought.parse()?).await?, Vec::<String>::new());
    let made = format!(
        "*Project Created:*\n*Project Name:* Shop\n*Project ID:* {bought}\n*Created By:* Ada Lovelace (ada@acme.test)\n*Plan:* Growth\n*Subscription Status:* active"
    );
    assert_eq!(cloud.hearers.slack.slack_texts(1).await, [made]);
    let events = cloud.hearers.analytics.arrived(1).await;
    assert_eq!(events.len(), 1);
    let event = events[0].json();
    assert_eq!(event["event"], json!("server/project_created"));
    assert_eq!(event["distinct_id"], json!("ada@acme.test"));

    // Ada has a project of that name, whatever its case. Grace has none.
    let path = format!("installations/{INSTALLATION}/resources");
    let asked = |name: &str, key: &str| {
        json!({ "name": name, "productId": "iap_oneuptime", "billingPlanId": "growth",
                "metadata": { "createStatusPage": false }, "key": key })
    };
    let shop_again = asked(" SHOP ", "key-2");
    let (status, answer) = cloud.call(&adas(), Method::POST, &path, shop_again).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let taken = "You already have a project with the same name. Choose another name.";
    assert_eq!(
        answer["error"]["fields"],
        json!([{ "key": "name", "message": taken }])
    );
    let graces = with(adas(), "user_email", json!("grace@acme.test"));
    let graces_shop = asked("Shop", "key-3");
    let (status, answer) = cloud
        .call(&graces, Method::POST, &path, graces_shop)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // The purchase cannot be kept: neither the project nor Bo's new account is.
    refuse(&cloud, "INSERT", "MarketplaceSubscription").await?;
    let bos = with(adas(), "user_email", json!("bo@acme.test"));
    let news = asked("News", "key-4");
    let (status, answer) = cloud.call(&bos, Method::POST, &path, news).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    let no_news = cloud.row("Project", "name = 'News'").await?;
    let no_bo = cloud.row("User", "email = 'bo@acme.test'").await?;
    assert_eq!([no_news, no_bo], [Value::Null, Value::Null]);
    assert_eq!(cloud.hearers.slack.slack_texts(2).await.len(), 2);
    cloud
        .change(r#"DROP TRIGGER refused ON "MarketplaceSubscription""#)
        .await?;

    // OneUptime Cloud's own server, put together as it is there, makes the same project, and lets
    // Ada, whose projects it remembers, into it at once.
    let ada = cloud.row("User", "email = 'ada@acme.test'").await?["_id"].clone();
    let ada = ada.as_str().ok_or("Ada")?;
    let known = server.resolver.get_user_global_permissions(ada).await?;
    assert!(known.project_ids.iter().any(|project| project == bought));
    cloud.router = server.router.clone();
    let blog = cloud.add("Blog", "key-5").await?;
    let project = cloud.purchase(&blog).await?["projectId"].clone();
    let blog = project.as_str().ok_or("a project")?;
    let known = server.resolver.get_user_global_permissions(ada).await?;
    assert!(known.project_ids.iter().any(|project| project == blog));
    assert_eq!(unlike(blog.parse()?).await?, Vec::<String>::new());
    Ok(())
}

/// Somebody without an account who buys through Vercel gets one, and it is told of as any other
/// new one: the people who run the server read of it once, and it counts as a sign-up, whether
/// Vercel sends the purchase again or the person buys more. A purchase that cannot be kept leaves
/// no account, and tells of none (#18596).
#[tokio::test]
async fn an_account_made_for_a_purchase_is_told_of_once_the_purchase_is_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut cloud = Cloud::new(&pool).await?;
    let hearers = AccountHearers::default();
    let (keys, api) = &cloud.vercel_at;
    let provider = VercelProvider::from_env(
        pool.clone(),
        &EnvSource::from_pairs(settings()),
        Arc::clone(&cloud.semaphore),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_vercel_at(keys, api)
    .with_records(NewProjects {
        records: hearers.records(&pool, SECRET).await?,
        ..NewProjects::on(pool.clone())
    });
    cloud.router = build_vercel_marketplace_router(Arc::new(provider));
    cloud.install().await?;
    let path = format!("installations/{INSTALLATION}/resources");
    let news = |key: &str| {
        json!({ "name": "News", "productId": "iap_oneuptime", "billingPlanId": "growth",
                "metadata": { "createStatusPage": false }, "key": key })
    };

    refuse(&cloud, "INSERT", "MarketplaceSubscription").await?;
    let bos = with(adas(), "user_email", json!("bo@acme.test"));
    let (status, answer) = cloud.call(&bos, Method::POST, &path, news("key-1")).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    cloud
        .change(r#"DROP TRIGGER refused ON "MarketplaceSubscription""#)
        .await?;

    for (name, key) in [("Shop", "key-2"), ("Shop", "key-2"), ("Blog", "key-3")] {
        cloud.add(name, key).await?;
    }
    let graces = with(adas(), "user_email", json!("grace@acme.test"));
    let graces = with(graces, "user_name", json!("Grace Hopper"));
    let (status, answer) = cloud
        .call(&graces, Method::POST, &path, news("key-4"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let of = |email: &str, name: &str| {
        format!(
            "*New OneUptime User:*\n*Email:* {email}\n*Name:* {name}\n*Phone:* N/A\n*Company:* N/A"
        )
    };
    let read = [
        of("ada@acme.test", "Ada Lovelace"),
        of("grace@acme.test", "Grace Hopper"),
    ];
    assert_eq!(hearers.read(2).await, read);
    let signed_up = ["ada@acme.test", "grace@acme.test"];
    assert_eq!(hearers.signed_up(2).await, signed_up);
    Ok(())
}

/// A key that has ended is refused by every server about a second later, as one turned off in the
/// Dashboard is, though each had gone by what it read of it for a while: the old one after new
/// secrets that leave it no time, the one of a resource that was deleted, and those of a team that
/// uninstalled OneUptime.
#[tokio::test]
async fn a_key_that_has_ended_is_refused_as_soon_as_one_turned_off_in_the_dashboard() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let ingest = Ingest::beside(&cloud);
    let installation = format!("installations/{INSTALLATION}");
    let (off, gone) = (
        DISABLED_INGESTION_KEY_MESSAGE,
        INVALID_INGESTION_TOKEN_MESSAGE,
    );
    for (name, method, path, refusals) in [
        ("Shop", Method::POST, "/secrets/rotate", [off, off]),
        ("Blog", Method::DELETE, "", [gone, gone]),
        // Its project is deleted once Vercel has been answered.
        ("Docs", Method::DELETE, "the installation", [off, gone]),
    ] {
        let resource = cloud.add(name, name).await?;
        let project = cloud.purchase(&resource).await?["projectId"].clone();
        let key = key_of(&resource)?;
        // Read for the first time, then as a key in use, which is remembered for a minute.
        for later in [Duration::ZERO, Duration::from_secs(2)] {
            ingest.clock.advance(later);
            let taken = ingest.takes(&key, Utc::now()).await?;
            assert_eq!(taken.map(Value::from), Ok(project.clone()));
        }
        let path = match path {
            "the installation" => installation.clone(),
            path => format!(
                "{installation}/resources/{}{path}",
                resource["id"].as_str().ok_or("an ID")?
            ),
        };
        let (status, answer) = cloud.call(&vercels_own(), method, &path, json!({})).await?;
        assert!(status.is_success(), "{answer}");
        ingest.clock.advance(Duration::from_millis(1_001));
        let refused = ingest.takes(&key, Utc::now()).await?.err();
        let refused = refused.ok_or("it is taken")?;
        assert!(refusals.contains(&refused.as_str()), "{name}: {refused}");
    }
    until(&cloud, "Deleted").await?;
    Ok(())
}

/// A project's audit log says which keys were made for its Vercel resource, and what became of
/// each once there were new secrets, as it does for keys made and changed in the Dashboard.
#[tokio::test]
async fn the_audit_log_has_the_keys_of_a_resource() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut cloud = Cloud::new(&pool).await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let records = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::without_key()
        },
    );
    let (keys, api) = &cloud.vercel_at;
    let provider = VercelProvider::from_env(
        pool.clone(),
        &EnvSource::from_pairs(settings()),
        Arc::clone(&cloud.semaphore),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_vercel_at(keys, api)
    .with_records(NewProjects {
        records: Arc::new(records),
        ..NewProjects::on(pool.clone())
    });
    cloud.router = build_vercel_marketplace_router(Arc::new(provider));
    cloud.install().await?;
    let shop = cloud.add("Shop", "key-1").await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();
    let id = shop["id"].as_str().ok_or("an ID")?;
    let rotate = format!("installations/{INSTALLATION}/resources/{id}/secrets/rotate");
    let mut made = vec![cloud.purchase(&shop).await?["details"]["telemetryIngestionKeyId"].clone()];
    for hours in [2, 0] {
        let body = json!({ "delayOldSecretsExpirationHours": hours });
        let (status, answer) = cloud.call(&adas(), Method::POST, &rotate, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        made.push(cloud.purchase(&shop).await?["details"]["telemetryIngestionKeyId"].clone());
    }
    let of_a_key = |table: &str| table == "TelemetryIngestionKey";
    let mut told = audit.events();
    told.retain(|event| of_a_key(&event.table_name));
    let keys: Vec<Value> = told.iter().map(|event| json!(event.record_id)).collect();
    assert_eq!(keys, made);
    assert!(told
        .iter()
        .all(|event| event.operation == "create" && json!(event.tenant_id) == project));
    let mut changed = audit.updates();
    changed.retain(|update| of_a_key(&update.event.table_name));
    let [expires, ended] = &changed[..] else {
        return Err(format!("{changed:?}").into());
    };
    assert_eq!(json!(expires.event.record_id), made[0]);
    assert!(expires.after["expiresAt"].is_string(), "{expires:?}");
    assert_eq!(json!(ended.event.record_id), made[1]);
    assert_eq!(ended.after["isEnabled"], json!(false), "{ended:?}");
    // The first was made as Ada added the resource, the others for nobody in particular.
    for (key, by) in made.iter().zip(["User", "System", "System"]) {
        let named = format!("_id = '{}'", key.as_str().ok_or("a key")?);
        let key = cloud.row("TelemetryIngestionKey", &named).await?;
        assert_eq!(key["createdByActorType"], json!(by));
        // It is the project's for good: no other can be given it.
        let stored = key["secretKey"].as_str().ok_or("a stored key")?;
        let key = ou_crypto::read_stored_value(stored, SECRET, None).ok_or("its key")?;
        let hash = key_hash("TelemetryIngestionKey", "secretKey", &key);
        let of_the_key = format!("key_hash = '{hash}'");
        let whose = cloud.row("ou_presented_keys", &of_the_key).await?;
        assert_eq!(whose["project_id"], project);
    }
    Ok(())
}

/// A resource deleted in Vercel takes its project with it as somebody in the Dashboard would: what is
/// kept of it on OneUptime Cloud says who had it, and that it went from Vercel (#17870).
#[tokio::test]
async fn a_project_deleted_from_vercel_leaves_what_any_deleted_project_does() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.router = Server::beside(&cloud).await?.router;
    cloud.install().await?;
    let shop = cloud.add("Shop", "key-1").await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();
    let id = shop["id"].as_str().ok_or("an ID")?;
    let path = format!("installations/{INSTALLATION}/resources/{id}");
    let deleted = cloud
        .call(&vercels_own(), Method::DELETE, &path, json!({}))
        .await?;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT);
    assert_eq!(cloud.row("Project", "true").await?, Value::Null);
    let kept = cloud.row("DeletedProject", "true").await?;
    for (column, value) in [
        ("projectId", project),
        ("projectName", json!("Shop")),
        ("planName", json!("Growth")),
        ("projectCreatedByUserName", json!("Ada Lovelace")),
        ("projectCreatedByUserEmail", json!("ada@acme.test")),
        ("projectDeletedByUserId", Value::Null),
        (
            "deletionReason",
            json!("Deleted from Vercel Marketplace: the team deleted the OneUptime resource or uninstalled OneUptime."),
        ),
    ] {
        assert_eq!(kept[column], value, "{column}");
    }
    Ok(())
}

#[tokio::test]
async fn what_a_row_does_not_hold_is_answered_as_node_answered_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    // A team that installs without saying who it is is kept by its ID.
    let path = format!("installations/{INSTALLATION}");
    let body = json!({ "credentials": { "access_token": ACCESS_TOKEN } });
    let (status, answer) = cloud.call(&adas(), Method::PUT, &path, body).await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    assert_eq!(cloud.installation().await?["accountName"], Value::Null);
    let shop = cloud.add("Shop", "k1").await?;

    // Its ingestion key cannot be read: no secret is made up, the call is to be retried.
    let unreadable_key =
        ou_crypto::encrypt_with_salt("key-of-another-secret", "other", b"vm-salt1");
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "secretKey" = $1"#)
        .bind(&unreadable_key)
        .execute(&pool)
        .await?;
    let body = json!({
        "name": "Shop",
        "productId": "iap_oneuptime",
        "billingPlanId": "growth",
        "metadata": {},
        "key": "k1",
    });
    let resources = format!("installations/{INSTALLATION}/resources");
    let (status, answer) = cloud.call(&adas(), Method::POST, &resources, body).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(answer["error"]["code"], json!("internal_error"));

    // A resource whose row holds nothing of what Vercel was shown, on a plan this server no
    // longer sells, and not yet ready.
    cloud
        .change(
            r#"UPDATE "MarketplaceSubscription"
               SET details = NULL, status = 'Pending', "externalPlanId" = 'retired'"#,
        )
        .await?;
    let id = shop["id"].as_str().ok_or("an ID")?;
    let one = format!("{resources}/{id}");
    let (status, answer) = cloud.call(&adas(), Method::GET, &one, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "id": id,
            "productId": "iap_oneuptime",
            "name": "OneUptime",
            "metadata": {},
            "status": "pending",
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_resource_is_added_only_as_asked_and_only_for_someone_vercel_vouches_for() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    let path = format!("installations/{INSTALLATION}/resources");
    let asked = json!({ "name": "Shop", "productId": "iap_oneuptime", "billingPlanId": "growth" });
    let (status, _) = cloud
        .call(&adas(), Method::POST, &path, asked.clone())
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing is installed");
    cloud.install().await?;
    let (status, answer) = cloud.call(&adas(), Method::POST, &path, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"]["fields"],
        json!([
            { "key": "name", "message": "Enter a name for the resource." },
            { "key": "billingPlanId", "message": "Choose one of OneUptime's plans." },
            { "key": "productId", "message": "The product is required." },
        ])
    );
    let long = with(asked.clone(), "name", json!("x".repeat(101)));
    let (_, answer) = cloud.call(&adas(), Method::POST, &path, long).await?;
    assert_eq!(
        answer["error"]["fields"],
        json!([{ "key": "name", "message": "A name can be at most 100 characters." }])
    );

    // Whose address nobody vouches for, or is none.
    let unverified = with(adas(), "user_email_verified", json!(false));
    let nameless = with(adas(), "user_email", json!("ada at acme"));
    for (claims, status, message) in [
        (
            &unverified,
            StatusCode::FORBIDDEN,
            "The user's email address is not verified.",
        ),
        (
            &nameless,
            StatusCode::BAD_REQUEST,
            "The user's email address is not valid.",
        ),
    ] {
        let refused = cloud
            .call(claims, Method::POST, &path, asked.clone())
            .await?;
        assert_eq!(refused.0, status);
        assert_eq!(refused.1["error"]["message"], json!(message));
    }
    // Where nobody may sign up with the address, no account is made for it either.
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "blockedEmailDomains" = 'acme.test'"#)
        .await?;
    let (status, refused) = cloud
        .call(&adas(), Method::POST, &path, asked.clone())
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        refused["error"]["user"]["message"],
        json!(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)
    );
    assert_eq!(
        cloud.row("User", "email = 'ada@acme.test'").await?,
        Value::Null
    );
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "blockedEmailDomains" = NULL"#)
        .await?;
    // Sign up is off: nobody new.
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "disableSignup" = true"#)
        .await?;
    let (_, refused) = cloud
        .call(&adas(), Method::POST, &path, asked.clone())
        .await?;
    assert_eq!(refused["error"]["message"], json!("Sign up is disabled."));
    // An account nobody verified, or a blocked one, is given no project.
    sqlx::query(
        r#"INSERT INTO "User" (version, email, slug, "isEmailVerified")
           VALUES (1, 'ada@acme.test', 'ada', false)"#,
    )
    .execute(&pool)
    .await?;
    for (change, message) in [
        (
            r#"UPDATE "User" SET "isBlocked" = false"#,
            "The OneUptime account's email address is not verified.",
        ),
        (
            r#"UPDATE "User" SET "isBlocked" = true"#,
            "The OneUptime account is blocked.",
        ),
    ] {
        cloud.change(change).await?;
        let (status, refused) = cloud
            .call(&adas(), Method::POST, &path, asked.clone())
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(refused["error"]["message"], json!(message));
        assert!(refused["error"]["user"]["message"].is_string());
    }
    assert_eq!(cloud.row("Project", "true").await?, Value::Null);
    assert_eq!(
        cloud.row("MarketplaceSubscription", "true").await?,
        Value::Null
    );
    // Verified, it owns the resource's project, sign up off or not.
    cloud
        .change(r#"UPDATE "User" SET "isBlocked" = false, "isEmailVerified" = true"#)
        .await?;
    let (status, _) = cloud
        .call(&adas(), Method::POST, &path, asked.clone())
        .await?;
    assert_eq!(status, StatusCode::OK);
    // Nothing is added to a team that uninstalled OneUptime.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET status = 'DeletePending'"#)
        .await?;
    let (status, _) = cloud.call(&adas(), Method::POST, &path, asked).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    // The database does not answer: Vercel asks again.
    cloud
        .change(r#"ALTER TABLE "VercelMarketplaceInstallation" RENAME TO "Gone""#)
        .await?;
    let own = format!("installations/{INSTALLATION}");
    let body = json!({ "credentials": { "access_token": "t" } });
    for (method, path) in [
        (Method::PUT, &own),
        (Method::GET, &own),
        (Method::DELETE, &own),
    ] {
        let (status, answer) = cloud.call(&adas(), method, path, body.clone()).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(answer["error"]["code"], json!("internal_error"));
    }
    let delivered = json!({ "installationId": INSTALLATION });
    let status = cloud
        .webhook("integration-configuration.removed", delivered)
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// Idempotent provision replay closes its transaction before issuing subsequent pool queries
/// (so even a 1-connection pool never deadlocks), refuses empty decrypted ingestion keys
/// instead of returning HTTP 200 with an empty token, and respects
/// `GlobalConfig.disableUserProjectCreation` for non-master-admin users.
#[tokio::test]
async fn vercel_provision_closes_replay_tx_refuses_empty_secret_and_enforces_project_creation_lock(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let first = cloud.add("Shop", "replay-single-conn").await?;

    // 1. Single-connection pool proves idempotent replay closes tx before pool queries.
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let single_cloud = Cloud::new(&single).await?;
    let replay = single_cloud.add("Shop", "replay-single-conn").await?;
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(key_of(&replay)?, key_of(&first)?);
    single.close().await;

    // 2. Empty stored or decrypted secretKey must return 500, never 200 with empty token.
    let resource_id = first["id"].as_str().ok_or("resource id")?;
    let key_id: String = sqlx::query_scalar(
        r#"SELECT details ->> 'telemetryIngestionKeyId'
           FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = $1"#,
    )
    .bind(resource_id)
    .fetch_one(&pool)
    .await?;
    let path = format!("installations/{INSTALLATION}/resources");
    let replay_body = json!({
        "name": "Shop",
        "productId": "iap_oneuptime",
        "billingPlanId": "growth",
        "metadata": { "createStatusPage": false },
        "key": "replay-single-conn",
    });
    for empty_secret in [String::new(), ou_crypto::encrypt("", SECRET)] {
        sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "secretKey" = $2 WHERE _id::text = $1"#)
            .bind(&key_id)
            .bind(&empty_secret)
            .execute(&pool)
            .await?;
        let (status, answer) = cloud
            .call(&adas(), Method::POST, &path, replay_body.clone())
            .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    }

    // 3. GlobalConfig.disableUserProjectCreation blocks non-master-admin users (both new
    //    and existing) while still allowing master admins.
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "disableUserProjectCreation" = true"#)
        .await?;
    let restricted_msg = "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.";

    // New user (would not be master admin): refused before inserting a User row.
    let newcomer = with(adas(), "user_email", json!("newcomer@acme.test"));
    let (status, refused) = cloud
        .call(
            &newcomer,
            Method::POST,
            &path,
            json!({
                "name": "Newcomer Shop",
                "productId": "iap_oneuptime",
                "billingPlanId": "growth",
                "metadata": { "createStatusPage": false },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["error"]["user"]["message"], json!(restricted_msg));
    assert_eq!(
        cloud.row("User", "email = 'newcomer@acme.test'").await?,
        Value::Null
    );

    // Existing non-master-admin user (ada@acme.test): refused.
    let (status, refused) = cloud
        .call(
            &adas(),
            Method::POST,
            &path,
            json!({
                "name": "Second Shop",
                "productId": "iap_oneuptime",
                "billingPlanId": "growth",
                "metadata": { "createStatusPage": false },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["error"]["user"]["message"], json!(restricted_msg));

    // Existing master admin: allowed even with disableUserProjectCreation = true.
    cloud
        .change(r#"UPDATE "User" SET "isMasterAdmin" = true WHERE email = 'ada@acme.test'"#)
        .await?;
    let (status, allowed) = cloud
        .call(
            &adas(),
            Method::POST,
            &path,
            json!({
                "name": "Admin Shop",
                "productId": "iap_oneuptime",
                "billingPlanId": "growth",
                "metadata": { "createStatusPage": false },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{allowed}");
    assert!(!key_of(&allowed)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn each_hour_vercel_is_told_what_a_team_used_and_each_month_what_it_owes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    // A team that has added nothing yet has nothing to show.
    let quiet = cloud.run("Marketplace:VercelBilling").await?;
    assert_eq!(quiet.records_processed, 1, "{}", quiet.summary);
    assert!(cloud.asked().is_empty());

    let shop = cloud.add("Shop", "").await?;
    // The hourly job reports the resource's hours, and Vercel's adapter takes them at once.
    cloud
        .change(
            r#"UPDATE "MarketplaceSubscription" SET "usageReportedUntil" = NOW() - INTERVAL '90 minutes'"#,
        )
        .await?;
    cloud
        .change(r#"UPDATE "Project" SET "trialEndsAt" = NULL"#)
        .await?;
    cloud.run("Marketplace:ReportUsage").await?;
    let hourly = cloud.row("MarketplaceUsageReport", "true").await?;
    assert_eq!(hourly["status"], json!("Reported"), "{hourly}");
    assert_eq!(hourly["breakdown"]["seats"].as_f64(), Some(1.0), "Ada");
    // That report ends at the top of this hour, which in a month's first hour is last month's:
    // the running totals are shown one of this hour's, as the job writes them.
    cloud
        .change(r#"DELETE FROM "MarketplaceUsageReport""#)
        .await?;
    cloud
        .report(&shop, Utc::now(), hourly["breakdown"].clone())
        .await?;
    cloud.run("Marketplace:VercelBilling").await?;
    let asked = cloud.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].method, "POST");
    assert_eq!(
        asked[0].uri,
        format!("/v1/installations/{INSTALLATION}/billing")
    );
    assert_eq!(
        asked[0].header("authorization"),
        format!("Bearer {ACCESS_TOKEN}")
    );
    let totals = asked[0].json();
    assert_eq!(
        totals["period"]["end"],
        json!(start_of_next_month(Utc::now()).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );
    let usage = totals["usage"].as_array().ok_or("usage")?;
    let names: Vec<&Value> = usage.iter().map(|item| &item["name"]).collect();
    assert_eq!(names, ["Users", "Active monitors", "Telemetry"]);
    assert_eq!(usage[0]["resourceId"], shop["id"]);
    assert_eq!(usage[0]["periodValue"], json!(1), "Ada");
    assert!(cloud.installation().await?["billingDataSentAt"].is_string());

    // Last month is over: it is invoiced once, a line for each kind of charge and plan. Its
    // invoice waits two hours: in a month's first ones, the month before it is the last invoiced.
    let month = start_of_month(Utc::now() - ChronoDuration::hours(2));
    let last_month = month - ChronoDuration::days(10);
    sqlx::query(r#"UPDATE "VercelMarketplaceInstallation" SET "createdAt" = $1"#)
        .bind(last_month)
        .execute(&pool)
        .await?;
    let growth = json!({ "units": 1234, "planId": "price_growth_monthly", "seats": 2,
                          "activeMonitors": 3, "seatsInUSD": 10.0, "activeMonitorsInUSD": 1.5,
                          "telemetryInUSD": 0.84 });
    let free = json!({ "units": 50, "planId": "price_free_monthly", "chargesInUSD": 0.5 });
    let hour = last_month + ChronoDuration::hours(5);
    cloud.report(&shop, hour, growth).await?;
    cloud
        .report(&shop, hour + ChronoDuration::hours(1), free)
        .await?;
    cloud
        .vercel
        .answer_json(200, json!({ "invoiceId": "inv_1" }));
    cloud.run("Marketplace:VercelBilling").await?;
    let asked = cloud.asked();
    assert_eq!(
        asked[0].uri,
        format!("/v1/installations/{INSTALLATION}/billing/invoices")
    );
    let invoice = asked[0].json();
    let iso = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let started = cloud.installation().await?["createdAt"]
        .as_str()
        .and_then(|at| at.parse::<DateTime<Utc>>().ok())
        .ok_or("when it was made")?;
    assert_eq!(
        invoice["externalId"],
        json!(format!(
            "oneuptime-{INSTALLATION}-{}",
            last_month.format("%Y-%m")
        ))
    );
    assert_eq!(
        invoice["period"],
        json!({ "start": iso(started), "end": iso(month) })
    );
    assert_eq!(
        invoice["invoiceDate"],
        iso(month - ChronoDuration::seconds(1))
    );
    assert_eq!(invoice["final"], Value::Null);
    let lines: Vec<(&str, &str, i64, &str)> = invoice["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            assert_eq!(item["resourceId"], shop["id"]);
            assert_eq!(item["price"], json!("0.01"));
            (
                item["billingPlanId"].as_str().unwrap_or_default(),
                item["name"].as_str().unwrap_or_default(),
                item["quantity"].as_i64().unwrap_or_default(),
                item["total"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("growth", "Users (Growth plan)", 1000, "10.00"),
            ("growth", "Active monitors", 150, "1.50"),
            ("growth", "Telemetry", 84, "0.84"),
            ("free", "Balance top-ups", 50, "0.50"),
        ]
    );
    assert_eq!(
        invoice["items"][0]["details"],
        json!("Shop: $22 per user per month, by the hour")
    );
    let until = |row: Value| {
        let until = row["invoicedUntil"].as_str().map(str::to_string);
        until.and_then(|until| until.parse::<DateTime<Utc>>().ok())
    };
    assert_eq!(until(cloud.installation().await?), Some(month));
    // The next hour, only the running totals.
    cloud.run("Marketplace:VercelBilling").await?;
    let asked = cloud.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].uri.ends_with("/billing"));

    // Its answer lost, the invoice is sent again: Vercel has it, and nobody pays twice.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET "invoicedUntil" = NULL"#)
        .await?;
    cloud.vercel.answer_json(
        409,
        json!({ "error": { "code": "conflict", "message": "exists" } }),
    );
    cloud.run("Marketplace:VercelBilling").await?;
    assert_eq!(until(cloud.installation().await?), Some(month));
    cloud.asked();

    // Vercel does not take it: the run fails, saying so on the installation too, and the next one
    // sends it again.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET "invoicedUntil" = NULL"#)
        .await?;
    cloud.vercel.answer(500, "upstream connect error");
    let failed = cloud.run("Marketplace:VercelBilling").await;
    assert!(failed.is_err_and(|err| err.to_string().contains("Vercel installations")));
    let installation = cloud.installation().await?;
    let error = installation["lastBillingError"]
        .as_str()
        .unwrap_or_default();
    assert!(error.contains("with HTTP 500"), "{error}");
    assert_eq!(installation["invoicedUntil"], Value::Null);
    cloud.run("Marketplace:VercelBilling").await?;
    let installation = cloud.installation().await?;
    assert_eq!(installation["lastBillingError"], Value::Null);
    assert_eq!(until(installation), Some(month));
    Ok(())
}

#[tokio::test]
async fn a_run_bills_who_it_has_time_for_and_says_whom_it_could_not() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    // Out of time: the next run starts with it.
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    let none = cloud.run_until("Marketplace:VercelBilling", over).await?;
    assert_eq!(none.records_processed, 0);
    assert!(cloud.asked().is_empty());
    // Another worker bills it.
    let held = cloud
        .semaphore
        .lock(LockRequest::new("vercel-marketplace-billing", INSTALLATION))
        .await?;
    cloud.run("Marketplace:VercelBilling").await?;
    assert!(cloud.asked().is_empty());
    cloud.semaphore.release(&held).await?;
    // Made before its token was kept, or encrypted with a secret this server does not have.
    let unreadable_token =
        ou_crypto::encrypt_with_salt("token-of-another-secret", "other", b"vm-salt2");
    for (value, error) in [
        (None, "has no access token."),
        (
            Some(unreadable_token.as_str()),
            "it was encrypted with another ENCRYPTION_SECRET.",
        ),
    ] {
        sqlx::query(r#"UPDATE "VercelMarketplaceInstallation" SET "accessToken" = $1"#)
            .bind(value)
            .execute(&pool)
            .await?;
        assert!(cloud.run("Marketplace:VercelBilling").await.is_err());
        let installation = cloud.installation().await?;
        let said = installation["lastBillingError"]
            .as_str()
            .unwrap_or_default();
        assert!(said.ends_with(error), "{said}");
    }
    assert!(cloud.asked().is_empty());
    Ok(())
}

/// Waits for what goes on after Vercel was answered: a minute at most, as deleting projects on a
/// busy database may take a while.
async fn until(cloud: &Cloud, status: &str) -> Fallible<Value> {
    for _ in 0..1200 {
        let installation = cloud.installation().await?;
        if installation["status"] == json!(status) {
            return Ok(installation);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "the installation never was {status}: {}",
        cloud.installation().await?
    )
    .into())
}

#[tokio::test]
async fn a_team_that_uninstalls_is_billed_to_the_end_and_its_projects_go() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    sqlx::query(r#"UPDATE "VercelMarketplaceInstallation" SET "createdAt" = $1"#)
        .bind(this_month())
        .execute(&pool)
        .await?;
    let used = json!({ "units": 700, "planId": "price_growth_monthly", "seatsInUSD": 7.0 });
    cloud.report(&shop, Utc::now(), used).await?;
    let path = format!("installations/{INSTALLATION}");
    let (status, answer) = cloud
        .call(&vercels_own(), Method::DELETE, &path, json!({}))
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::OK, json!({ "finalized": false }))
    );
    let installation = until(&cloud, "Deleted").await?;
    assert_eq!(
        installation["accessToken"],
        Value::Null,
        "the token is forgotten"
    );
    assert_eq!(installation["lastBillingError"], Value::Null);
    let asked = cloud.asked();
    let uris: Vec<&str> = asked.iter().map(|seen| seen.uri.as_str()).collect();
    let own = format!("/v1/installations/{INSTALLATION}/billing");
    assert_eq!(uris, [format!("{own}/invoices"), format!("{own}/finalize")]);
    let invoice = asked[0].json();
    assert_eq!(invoice["final"], json!(true));
    assert_eq!(
        invoice["externalId"],
        json!(format!("oneuptime-{INSTALLATION}-final"))
    );
    assert_eq!(invoice["items"][0]["total"], json!("7.00"));
    let purchase = cloud.purchase(&shop).await?;
    assert_eq!(purchase["status"], json!("Cancelled"));
    assert_eq!(cloud.row("Project", "true").await?, Value::Null);
    let keys: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TelemetryIngestionKey" WHERE "isEnabled" = true"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(keys, 0);
    // Done with: nothing more is sent, whoever asks again.
    for _ in 0..2 {
        let (_, answer) = cloud
            .call(&vercels_own(), Method::DELETE, &path, json!({}))
            .await?;
        assert_eq!(answer, json!({ "finalized": true }));
    }
    cloud.run("Marketplace:VercelBilling").await?;
    assert!(cloud.asked().is_empty());

    // Nothing was ever added: done with at once.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET "installationId" = 'icfg_before'"#)
        .await?;
    cloud
        .change(r#"DELETE FROM "MarketplaceUsageReport""#)
        .await?;
    cloud
        .change(r#"DELETE FROM "MarketplaceSubscription""#)
        .await?;
    let never_installed = json!({ "installationId": INSTALLATION });
    let status = cloud
        .webhook("integration-configuration.removed", never_installed)
        .await?;
    assert_eq!(status, StatusCode::OK);
    cloud.install().await?;
    let removed = json!({ "configuration": { "id": INSTALLATION } });
    cloud
        .webhook("integration-configuration.removed", removed)
        .await?;
    assert_eq!(cloud.installation().await?["status"], json!("Deleted"));
    assert!(cloud.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_team_that_uninstalls_is_billed_for_last_usage_and_unbilled_credits_on_final_invoice(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    sqlx::query(r#"UPDATE "VercelMarketplaceInstallation" SET "createdAt" = $1"#)
        .bind(this_month())
        .execute(&pool)
        .await?;
    // Prior report ending 2 hours ago ($7.00), out of trial, plus unbilled AI ($25.00) and
    // SMS/Call ($10.00) prepaid balance top-ups bought within the current clock hour.
    let two_hours_ago =
        (Utc::now() - ChronoDuration::hours(2)).max(this_month() + ChronoDuration::minutes(1));
    let prior = json!({ "units": 700, "planId": "price_growth_monthly", "seatsInUSD": 7.0 });
    cloud.report(&shop, two_hours_ago, prior).await?;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET "usageReportedUntil" = $1"#)
        .bind(two_hours_ago)
        .execute(&pool)
        .await?;
    cloud
        .change(r#"UPDATE "Project" SET "trialEndsAt" = NULL"#)
        .await?;
    let purchase = cloud.purchase(&shop).await?;
    let subscription_id = Uuid::parse_str(purchase["_id"].as_str().ok_or("subscription id")?)?;
    let project_id = Uuid::parse_str(purchase["projectId"].as_str().ok_or("project id")?)?;
    for (balance_type, amount_in_usd) in [("AI", 25.0_f64), ("SmsOrCall", 10.0_f64)] {
        sqlx::query(
            r#"INSERT INTO "MarketplaceCharge" (
                   "version", "marketplaceSubscriptionId", "projectId",
                   "marketplace", "balanceType", "amountInUSD", "isAutomatic",
                   "createdByActorType"
               )
               VALUES (1, $1, $2, 'Vercel', $3, ($4::float8)::numeric, false, 'System')"#,
        )
        .bind(subscription_id)
        .bind(project_id)
        .bind(balance_type)
        .bind(amount_in_usd)
        .execute(&pool)
        .await?;
    }

    let path = format!("installations/{INSTALLATION}");
    let (status, answer) = cloud
        .call(&vercels_own(), Method::DELETE, &path, json!({}))
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::OK, json!({ "finalized": false }))
    );
    let installation = until(&cloud, "Deleted").await?;
    assert_eq!(installation["lastBillingError"], Value::Null);

    // Final report was written with isFinal = true and claimed both unbilled credit charges.
    let final_report = cloud
        .row(
            "MarketplaceUsageReport",
            r#"COALESCE(("breakdown"->>'isFinal')::boolean, false) = true"#,
        )
        .await?;
    assert_eq!(final_report["status"], json!("Reported"), "{final_report}");
    let final_report_id = Uuid::parse_str(final_report["_id"].as_str().ok_or("final report id")?)?;
    let claimed_charges: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MarketplaceCharge"
           WHERE "marketplaceSubscriptionId" = $1 AND "marketplaceUsageReportId" = $2"#,
    )
    .bind(subscription_id)
    .bind(final_report_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(claimed_charges, 2);

    // The final invoice must cover the prior $7.00 report, the $25.00 + $10.00 credit top-ups,
    // AND the final seat usage report written by deprovision during uninstall.
    let asked = cloud.asked();
    let uris: Vec<&str> = asked.iter().map(|seen| seen.uri.as_str()).collect();
    let own = format!("/v1/installations/{INSTALLATION}/billing");
    assert_eq!(uris, [format!("{own}/invoices"), format!("{own}/finalize")]);
    let invoice = asked[0].json();
    assert_eq!(invoice["final"], json!(true));
    assert_eq!(
        invoice["externalId"],
        json!(format!("oneuptime-{INSTALLATION}-final"))
    );
    let items = invoice["items"].as_array().ok_or("invoice items")?;
    let users_item = items
        .iter()
        .find(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("Users"))
        })
        .ok_or_else(|| format!("missing Users line item on final invoice: {invoice}"))?;
    let users_cents = users_item["quantity"].as_i64().unwrap_or_default();
    assert!(
        users_cents > 700,
        "expected Users line item to exceed prior $7.00 with final usage report, got {users_cents} cents: {invoice}"
    );
    let topups_item = items
        .iter()
        .find(|item| item["name"] == json!("Balance top-ups"))
        .ok_or_else(|| format!("missing Balance top-ups line item on final invoice: {invoice}"))?;
    assert_eq!(topups_item["total"], json!("35.00"), "{invoice}");
    assert_eq!(topups_item["quantity"], json!(3500), "{invoice}");
    let total_cents: i64 = items
        .iter()
        .filter_map(|item| item["quantity"].as_i64())
        .sum();
    assert!(
        total_cents > 4200,
        "expected final invoice to exceed $42.00 ($7 prior + $35 top-ups + final usage), got {total_cents} cents: {invoice}"
    );
    Ok(())
}

#[tokio::test]
async fn a_final_invoice_vercel_does_not_take_is_tried_for_a_day() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    cloud.vercel.answer(503, "try later");
    let path = format!("installations/{INSTALLATION}");
    cloud
        .call(&vercels_own(), Method::DELETE, &path, json!({}))
        .await?;
    // The uninstall goes on after the answer: its projects are deleted first, which a busy
    // database may take a while for.
    let mut installation = Value::Null;
    for _ in 0..1200 {
        installation = cloud.installation().await?;
        if installation["lastBillingError"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let error = installation["lastBillingError"]
        .as_str()
        .unwrap_or_default();
    assert!(error.contains("HTTP 503"), "{installation}");
    assert_eq!(installation["status"], json!("DeletePending"));
    assert_eq!(cloud.purchase(&shop).await?["status"], json!("Cancelled"));
    // It is not installed again meanwhile, nor is the installation billed as one in use.
    let body = json!({ "credentials": { "access_token": "t" } });
    let (status, _) = cloud.call(&adas(), Method::PUT, &path, body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    // Each hour the job tries again, until Vercel's 24 hours are over.
    cloud.asked();
    cloud.vercel.answer(503, "try later");
    assert!(cloud.run("Marketplace:VercelBilling").await.is_err());
    assert_eq!(cloud.asked().len(), 1);
    cloud
        .change(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "deleteRequestedAt" = NOW() - INTERVAL '24 hours'"#,
        )
        .await?;
    cloud.vercel.answer(503, "try later");
    cloud.run("Marketplace:VercelBilling").await?;
    assert_eq!(cloud.installation().await?["status"], json!("Deleted"));
    Ok(())
}

#[tokio::test]
async fn a_resource_the_team_deletes_is_billed_to_the_end_and_its_project_goes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    // Out of its trial, half an hour since its last report.
    cloud
        .change(
            r#"UPDATE "MarketplaceSubscription" SET "usageReportedUntil" = NOW() - INTERVAL '30 minutes'"#,
        )
        .await?;
    cloud
        .change(r#"UPDATE "Project" SET "trialEndsAt" = NULL"#)
        .await?;
    let id = shop["id"].as_str().ok_or("an ID")?;
    let path = format!("installations/{INSTALLATION}/resources/{id}");
    let (status, answer) = cloud
        .call(&adas(), Method::DELETE, &path, json!({}))
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    let purchase = cloud.purchase(&shop).await?;
    assert_eq!(purchase["status"], json!("Cancelled"));
    assert_eq!(purchase["externalState"], json!("deleted"));
    assert_eq!(purchase["projectId"], Value::Null);
    // Its last half hour is billed, before its project went.
    let last = cloud.row("MarketplaceUsageReport", "true").await?;
    assert_eq!(last["status"], json!("Reported"), "{last}");
    assert_eq!(last["breakdown"]["isFinal"], json!(true), "{last}");
    assert_eq!(
        cloud.row("Project", r#""deletedAt" IS NULL"#).await?,
        Value::Null
    );
    // Deleted again: there is nothing left to do.
    let (status, _) = cloud
        .call(&adas(), Method::DELETE, &path, json!({}))
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let reports: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "MarketplaceUsageReport""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(reports, 1);
    Ok(())
}

#[tokio::test]
async fn projects_left_behind_by_ended_resources_go_with_the_next_run() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    let blog = cloud.add("Blog", "").await?;
    // As when the process stopped between ending the purchase and deleting the project; somebody
    // deleted the other one in OneUptime.
    cloud
        .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
        .await?;
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id::text = $1"#)
        .bind(cloud.purchase(&blog).await?["projectId"].as_str())
        .execute(&pool)
        .await?;
    cloud.run("Marketplace:VercelBilling").await?;
    for resource in [&shop, &blog] {
        assert_eq!(cloud.purchase(resource).await?["projectId"], Value::Null);
    }
    assert_eq!(
        cloud.row("Project", r#""deletedAt" IS NULL"#).await?,
        Value::Null
    );

    // One that cannot be deleted now does not stop the run; it goes with a later one.
    let news = cloud.add("News", "").await?;
    cloud
        .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
        .await?;
    // Nor does a run out of time delete it.
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    cloud.run_until("Marketplace:VercelBilling", over).await?;
    assert!(cloud.purchase(&news).await?["projectId"].is_string());
    cloud
        .change(
            r#"CREATE FUNCTION keep() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'not now'; END $$ LANGUAGE plpgsql"#,
        )
        .await?;
    cloud
        .change(
            r#"CREATE TRIGGER keep BEFORE DELETE ON "Project" FOR EACH ROW EXECUTE FUNCTION keep()"#,
        )
        .await?;
    cloud.run("Marketplace:VercelBilling").await?;
    assert!(cloud.purchase(&news).await?["projectId"].is_string());
    cloud.change(r#"DROP TRIGGER keep ON "Project""#).await?;
    cloud.run("Marketplace:VercelBilling").await?;
    assert_eq!(cloud.purchase(&news).await?["projectId"], Value::Null);
    Ok(())
}

/// A project goes with its resource only while the resource is all that paid for it. While a run is
/// about to delete it, its owner has it paid for in another way: it stays (#18285).
#[tokio::test]
async fn a_project_that_has_left_its_ended_resource_is_kept() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    cloud
        .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
        .await?;
    let purchase = cloud.purchase(&shop).await?;
    let project = purchase["projectId"].as_str().ok_or("a project")?;
    // Its owner's change is under way, and the run waits for it.
    let change = LockRequest::new("project-billing-change", project);
    let held = cloud.semaphore.lock(change).await?;
    let (ran, moved) = tokio::join!(cloud.run("Marketplace:VercelBilling"), async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let left = r#"UPDATE "MarketplaceSubscription" SET "projectId" = NULL"#;
        let left = cloud.change(left).await;
        left.and(cloud.semaphore.release(&held).await.map_err(Into::into))
    });
    moved?;
    ran?;
    let kept = cloud.row("Project", r#""deletedAt" IS NULL"#).await?;
    assert_eq!(kept["_id"], purchase["projectId"]);
    Ok(())
}

/// A plan a team changes in Vercel is told as one changed in the Dashboard is: the project's owners
/// read what stopped working, and the people who run the server and the product's analytics hear of
/// the change. All of them once, and nobody of a call that changes no plan (#17620).
#[tokio::test]
async fn a_plan_changed_on_vercel_is_told_as_one_changed_in_the_dashboard() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();
    let project_is = format!("_id = '{}'", project.as_str().ok_or("a project")?);
    let path = format!(
        "installations/{INSTALLATION}/resources/{}",
        shop["id"].as_str().ok_or("a resource")?
    );
    // The access checks remember the plan, and the operator read of the new project.
    let access = Arc::clone(&cloud.access);
    let now_on = |plan: PlanType| (plan, false);
    assert_eq!(standing(&access, &project).await?, now_on(PlanType::Growth));
    assert_eq!(cloud.slack.slack_texts(1).await.len(), 1);
    cloud.slack.clear();

    // To a larger plan: nothing of the project stops, so its owners need not be told.
    let to_scale = json!({ "billingPlanId": "scale" });
    let (status, moved) = cloud.call(&adas(), Method::PATCH, &path, to_scale).await?;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(standing(&access, &project).await?, now_on(PlanType::Scale));
    assert_eq!(cloud.slack.slack_texts(1).await.len(), 1);
    assert_eq!(cloud.hearers.analytics.arrived(1).await.len(), 1);
    assert!(cloud.owed.emails().await?.is_empty());

    // The project uses what the larger plan sells, at its price for a year. A new name, sent with
    // the plan the resource has, changes neither the plan nor the price, and tells nobody.
    cloud
        .change(r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_scale_yearly'"#)
        .await?;
    cloud
        .change(
            r#"INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt")
               SELECT gen_random_uuid(), 1, _id, 'Terraform', 'terraform', gen_random_uuid()::text,
                   NOW() + INTERVAL '30 days' FROM "Project""#,
        )
        .await?;
    cloud
        .change(
            r#"INSERT INTO "ProjectSCIM" (_id, version, "projectId", name, "bearerToken")
               SELECT gen_random_uuid(), 1, _id, 'Okta', 'token-hash' FROM "Project""#,
        )
        .await?;
    let renamed = json!({ "name": "Acme Store", "billingPlanId": "scale" });
    let (status, answer) = cloud.call(&adas(), Method::PATCH, &path, renamed).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let row = cloud.row("Project", &project_is).await?;
    assert_eq!(row["name"], json!("Acme Store"));
    assert_eq!(row["paymentProviderPlanId"], json!("price_scale_yearly"));
    assert_eq!(row["planName"], json!("Scale"));

    // Down to Free: API keys and SCIM connections stop, which the owners read once. Vercel sends
    // the change again when it got no answer, here after the project's part of it was done.
    let to_free = json!({ "billingPlanId": "free" });
    for _ in 0..2 {
        let (status, moved) = cloud
            .call(&adas(), Method::PATCH, &path, to_free.clone())
            .await?;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["billingPlan"]["id"], json!("free"));
        assert_eq!(standing(&access, &project).await?, now_on(PlanType::Free));
        cloud
            .change(r#"UPDATE "MarketplaceSubscription" SET "externalPlanId" = 'scale'"#)
            .await?;
    }
    let subject = "API keys stopped working and SCIM stopped adding people in Acme Store";
    let mut told = vec![("ada@acme.test".to_string(), subject.to_string())];
    assert_eq!(cloud.owed.emails().await?, told);

    // Back to Growth, which ends the list of what the others heard.
    let to_growth = json!({ "billingPlanId": "growth" });
    let (status, moved) = cloud
        .call(&adas(), Method::PATCH, &path, to_growth.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{moved}");
    let read = cloud.slack.slack_texts(3).await;
    let plan_in = |text: &String| {
        let line = text.lines().find(|line| line.starts_with("*Plan:*"));
        line.unwrap_or_default().to_string()
    };
    let mut plans: Vec<String> = read.iter().map(plan_in).collect();
    plans.sort();
    assert_eq!(plans, ["*Plan:* Free", "*Plan:* Growth", "*Plan:* Scale"]);
    let mut moves: Vec<Value> = Vec::new();
    for seen in cloud.hearers.analytics.arrived(3).await {
        assert_eq!(seen.uri, "/capture/");
        let event = seen.json();
        assert_eq!(event["event"], json!("server/subscription_plan_changed"));
        assert_eq!(event["distinct_id"], json!("ada@acme.test"));
        let about = &event["properties"];
        assert_eq!(about["seats"], json!(1));
        moves.push(json!([about["old_plan"], about["new_plan"]]));
    }
    moves.sort_by_key(Value::to_string);
    let made = [["Free", "Growth"], ["Growth", "Scale"], ["Scale", "Free"]];
    assert_eq!(json!(moves), json!(made));

    // OneUptime Cloud's own server, put together as it is there, goes by the plan at once and
    // owes the owners the email too, which the project's email log says.
    let server = Server::beside(&cloud).await?;
    cloud.router = server.router.clone();
    let checks = &server.resolver;
    assert_eq!(standing(checks, &project).await?, now_on(PlanType::Growth));
    let (status, moved) = cloud.call(&adas(), Method::PATCH, &path, to_free).await?;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(standing(checks, &project).await?, now_on(PlanType::Free));
    let subject = "API keys stopped working in Acme Store";
    told.push(("ada@acme.test".to_string(), subject.to_string()));
    assert_eq!(cloud.owed.emails().await?, told);
    let is_it = format!("\"subject\" = '{subject}'");
    let logged = cloud.row("EmailLog", &is_it).await?;
    assert_eq!(logged["toEmail"], json!("ada@acme.test"));
    assert_eq!(logged["projectId"], project);

    // A project without a plan had nothing that could stop: its owners need not be told of its
    // first.
    cloud
        .change(r#"UPDATE "Project" SET "paymentProviderPlanId" = NULL, "planName" = NULL"#)
        .await?;
    let (status, moved) = cloud.call(&adas(), Method::PATCH, &path, to_growth).await?;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(standing(checks, &project).await?, now_on(PlanType::Growth));
    assert_eq!(cloud.owed.emails().await?, told);
    Ok(())
}

/// A project renamed in OneUptime keeps its name while its plan or a setting is changed in Vercel,
/// also when Vercel sends the name the resource has. A resource that gets another name in Vercel
/// renames its project (#18594).
#[tokio::test]
async fn a_project_renamed_in_oneuptime_is_renamed_only_with_its_resource() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    let path = format!(
        "installations/{INSTALLATION}/resources/{}",
        shop["id"].as_str().ok_or("a resource")?
    );
    cloud
        .change(r#"UPDATE "Project" SET name = 'Storefront'"#)
        .await?;

    let no_monitors = json!({ "metadata": { "monitorProductionDomains": false } });
    for (sent, resource, project, plan) in [
        (
            json!({ "billingPlanId": "scale" }),
            "Shop",
            "Storefront",
            "Scale",
        ),
        (no_monitors, "Shop", "Storefront", "Scale"),
        (
            json!({ "name": "Shop", "billingPlanId": "growth" }),
            "Shop",
            "Storefront",
            "Growth",
        ),
        (
            json!({ "name": "Acme Store" }),
            "Acme Store",
            "Acme Store",
            "Growth",
        ),
    ] {
        let (status, answer) = cloud
            .call(&adas(), Method::PATCH, &path, sent.clone())
            .await?;
        assert_eq!(status, StatusCode::OK, "{sent}: {answer}");
        assert_eq!(answer["name"], json!(resource), "{sent}");
        let row = cloud.row("Project", "TRUE").await?;
        assert_eq!(row["name"], json!(project), "{sent}");
        assert_eq!(row["planName"], json!(plan), "{sent}");
    }
    let purchase = cloud.purchase(&shop).await?;
    let settings = &purchase["details"]["metadata"];
    assert_eq!(settings["monitorProductionDomains"], json!(false));
    Ok(())
}

/// A team that does not pay an invoice has its projects suspended until it does, and a server goes
/// by that from a project's next request, though it remembers each for a minute (#17594).
#[tokio::test]
async fn an_unpaid_invoice_suspends_a_teams_projects_until_it_is_paid() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    let of_the_team =
        json!({ "installationId": INSTALLATION, "invoiceId": "inv_1", "amount": "7.00" });
    let told = format!("/v1/installations/{INSTALLATION}/events");
    let project_id = cloud.purchase(&shop).await?["projectId"].clone();
    let project = format!("_id = '{}'", project_id.as_str().ok_or("a project")?);
    let paid_for = (PlanType::Growth, false);
    assert_eq!(standing(&cloud.access, &project_id).await?, paid_for);
    for (event, status, on_vercel, billing) in [
        (
            "marketplace.invoice.overdue",
            "Suspended",
            "suspended",
            "unpaid",
        ),
        ("marketplace.invoice.paid", "Active", "ready", "active"),
    ] {
        // Sent twice, as webhooks are: the second changes nothing.
        for times in [1, 0] {
            let delivered = cloud.webhook(event, of_the_team.clone()).await?;
            assert_eq!(delivered, StatusCode::OK);
            let asked = cloud.asked();
            assert_eq!(asked.len(), times);
            for seen in asked {
                assert_eq!(seen.uri, told);
                assert_eq!(
                    seen.json(),
                    json!({ "event": { "type": "resource.updated", "resourceId": shop["id"] } })
                );
            }
        }
        assert_eq!(cloud.purchase(&shop).await?["status"], json!(status));
        let row = cloud.row("Project", &project).await?;
        assert_eq!(row["paymentProviderSubscriptionStatus"], json!(billing));
        let now = (PlanType::Growth, billing == "unpaid");
        assert_eq!(standing(&cloud.access, &project_id).await?, now, "{event}");
        let path = format!(
            "installations/{INSTALLATION}/resources/{}",
            shop["id"].as_str().unwrap_or_default()
        );
        let (_, read) = cloud
            .call(&vercels_own(), Method::GET, &path, json!({}))
            .await?;
        assert_eq!(read["status"], json!(on_vercel));
    }
    // Vercel not reached, or the installation gone: the project's state is kept all the same.
    cloud.vercel.answer(500, "no");
    cloud
        .webhook("marketplace.invoice.overdue", of_the_team.clone())
        .await?;
    assert_eq!(cloud.purchase(&shop).await?["status"], json!("Suspended"));
    cloud
        .change(r#"DELETE FROM "VercelMarketplaceInstallation""#)
        .await?;
    cloud
        .webhook("marketplace.invoice.paid", of_the_team.clone())
        .await?;
    assert_eq!(cloud.purchase(&shop).await?["status"], json!("Active"));
    // OneUptime Cloud's own server, put together as it is there, goes by it too.
    let server = Server::beside(&cloud).await?;
    let stand_in = std::mem::replace(&mut cloud.router, server.router.clone());
    for (event, is_unpaid) in [
        ("marketplace.invoice.overdue", true),
        ("marketplace.invoice.paid", false),
    ] {
        let resolver = &server.resolver;
        let before = (PlanType::Growth, !is_unpaid);
        assert_eq!(standing(resolver, &project_id).await?, before, "{event}");
        let delivered = cloud.webhook(event, of_the_team.clone()).await?;
        assert_eq!(delivered, StatusCode::OK);
        let now = (PlanType::Growth, is_unpaid);
        assert_eq!(standing(resolver, &project_id).await?, now, "{event}");
    }
    cloud.router = stand_in;

    // Anything else is acknowledged.
    for (event, payload) in [
        ("marketplace.invoice.notpaid", of_the_team.clone()),
        ("marketplace.invoice.refunded", of_the_team.clone()),
        ("marketplace.invoice.created", of_the_team.clone()),
        ("marketplace.invoice.paid", json!({})),
    ] {
        assert_eq!(cloud.webhook(event, payload).await?, StatusCode::OK);
    }
    // Not Vercel's, or not a webhook.
    let body = json!({ "type": "marketplace.invoice.overdue", "payload": of_the_team }).to_string();
    let (status, _) = cloud.deliver("00ff", body).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let body = json!({ "payload": {} }).to_string();
    let signature = sign_vercel_webhook(body.as_bytes(), CLIENT_SECRET)?;
    let (status, _) = cloud.deliver(&signature, body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// OneUptime Cloud's own server on the database: what answers Vercel there, the records every
/// request reads and writes, and what keeps people's permissions between requests.
struct Server {
    router: Router,
    records: Arc<PgService>,
    resolver: Arc<PgAuthResolver>,
    signing_key: TokenSigningKey,
}

impl Server {
    /// Put together beside `cloud`, on its database, with its stand-ins for Vercel.
    async fn beside(cloud: &Cloud) -> Fallible<Self> {
        let pool = &cloud.pool;
        let (keys, api) = &cloud.vercel_at;
        let env = EnvSource::from_pairs(settings());
        let config = AppConfig::from_env(&env, Some(AppRole::All), None)?;
        let mut datastores = Datastores::connect(&env, Duration::ZERO).await?;
        datastores.postgres = pool.clone();
        let module = OneUptimeEnterprise::with_vercel_at(keys, api);
        let module: Arc<dyn EnterpriseModule> = Arc::new(module);
        let database = AppDatabase::with_enterprise(&env, &datastores, Some(&module))?;
        let signing_key = TokenSigningKey::from_encryption_secret(Some(SECRET));
        let resolver = Arc::new(
            access_checks(pool, &settings())
                .with_shared_cache(Arc::new(LocalCacheBackend::new(1_000))),
        );
        let refresher: Arc<dyn PermissionRefresher> = resolver.clone();
        assert!(database.permissions().relay_to(refresher));
        let context = EnterpriseContext {
            config: &config,
            env: &env,
            datastores: &datastores,
            signing_key: &signing_key,
            database: &database,
            auth: Some(&resolver),
            identity: None,
        };
        let routers = module.routers(&context);
        let mut for_vercel = routers
            .into_iter()
            .filter(|router| router.name.contains("purchase and vercel"));
        let router = for_vercel.next().ok_or("nothing answers Vercel")?.router?;
        Ok(Self {
            router,
            records: database.service(),
            resolver,
            signing_key,
        })
    }

    /// Whether the server answers `person`, signed in, when they ask what monitors `project` has.
    async fn answers(&self, person: Uuid, project: &Value) -> Fallible<bool> {
        let session = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" (_id, version, "userId", "refreshToken",
                   "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $1::text, NOW() + INTERVAL '1 day', false)"#,
        )
        .bind(session)
        .bind(person)
        .execute(self.records.primary_pool().ok_or("a database")?)
        .await?;
        let token = sign_session_token(
            self.signing_key.active_key(),
            &SessionTokenFields {
                user_id: person.to_string(),
                email: "someone@acme.test".to_string(),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        );
        let mut input = AuthRequestInput::default();
        let bearer = format!("Bearer {token}").parse()?;
        input.headers.insert(header::AUTHORIZATION, bearer);
        let project = project.as_str().ok_or("a project")?.parse()?;
        input.headers.insert(HEADER_PROJECT_ID, project);
        let props = authenticate_request(self.resolver.as_ref(), &input).await?;
        let monitors = find_table("Monitor").ok_or("the table of monitors")?;
        let asked = self.records.find_by(
            monitors,
            serde_json::Map::new(),
            None,
            None,
            0,
            10,
            &props,
            false,
        );
        match asked.await {
            Ok(_) => Ok(true),
            Err(DbError::NotAuthorized(_)) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }
}

/// Where a person of a project is named: on call, as an owner, in an incident, in an MCP client
/// they connected, and in how they are told of it.
const NAMED_IN: [&str; 9] = [
    "OnCallDutyPolicyScheduleLayerUser",
    "OnCallDutyPolicyEscalationRuleUser",
    "MonitorOwnerUser",
    "IncidentOwnerUser",
    "IncidentMember",
    "McpOAuthGrant",
    "UserSMS",
    "UserNotificationRule",
    "WorkspaceUserAuthToken",
];

/// Puts a row into `table` holding `given`, and anything in every other column that must hold
/// something. What it names need not exist (`conn` checks no foreign key).
async fn put(conn: &mut PgConnection, table: &str, given: Value) -> Fallible<Uuid> {
    let required: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT column_name::text, data_type::text FROM information_schema.columns
           WHERE table_schema = 'public' AND table_name = $1 AND is_nullable = 'NO'"#,
    )
    .bind(table)
    .fetch_all(&mut *conn)
    .await?;
    assert!(!required.is_empty(), "there is no table {table}");
    let id = Uuid::new_v4();
    let mut row = serde_json::Map::new();
    for (column, data_type) in required {
        let anything = match data_type.as_str() {
            "uuid" => json!(Uuid::new_v4()),
            "boolean" => json!(false),
            "integer" | "smallint" => json!(1),
            "timestamp with time zone" => json!(Utc::now()),
            "jsonb" => json!({}),
            _ => json!(id.simple().to_string()[..8]),
        };
        row.insert(column, anything);
    }
    row.insert("_id".to_string(), json!(id));
    row.extend(given.as_object().cloned().unwrap_or_default());
    let sql = format!(
        r#"INSERT INTO "{table}" SELECT * FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(conn)
        .await
        .map_err(|err| format!("{table}: {err}"))?;
    Ok(id)
}

/// The tables of [`NAMED_IN`] that name `person` in `project`.
async fn named_in(pool: &PgPool, person: Uuid, project: &Value) -> Fallible<Vec<&'static str>> {
    let mut found = Vec::new();
    for table in NAMED_IN {
        let sql = format!(
            r#"SELECT EXISTS (SELECT 1 FROM "{table}" WHERE "userId" = $1
                   AND "projectId" = $2::uuid AND "deletedAt" IS NULL)"#
        );
        let is_named: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(person)
            .bind(project.as_str())
            .fetch_one(pool)
            .await?;
        if is_named {
            found.push(table);
        }
    }
    Ok(found)
}

/// Somebody who leaves the Vercel team is out of its projects from their next request on, as
/// somebody taken out of one in the Dashboard is: on call nowhere, owning nothing, with their
/// MCP clients and phone gone, and the project's seats counted again. A project whose last owner
/// they are keeps them. One that could not let them go has Vercel tell it again. Neither keeps
/// them in the others.
#[tokio::test]
async fn someone_who_leaves_the_team_is_out_of_its_projects_from_their_next_request() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut cloud = Cloud::new(&pool).await?;
    let server = Server::beside(&cloud).await?;
    cloud.install().await?;

    // Ada alone owns Shop. Grace owns Blog and Docs, and Ada owns Blog beside her. Whoever made a
    // project is in its Members too.
    let (ada, grace) = ("ada@acme.test", "grace@acme.test");
    let mut projects = Vec::new();
    for (name, owner) in [("Shop", ada), ("Blog", grace), ("Docs", grace)] {
        let path = format!("installations/{INSTALLATION}/resources");
        let body = json!({ "name": name, "productId": "iap_oneuptime", "billingPlanId": "growth",
            "metadata": { "createStatusPage": false }, "key": format!("key-{name}") });
        let adds = with(adas(), "user_email", json!(owner));
        let (status, resource) = cloud.call(&adds, Method::POST, &path, body).await?;
        assert_eq!(status, StatusCode::OK, "{resource}");
        projects.push(cloud.purchase(&resource).await?["projectId"].clone());
    }
    let [shop, blog, docs] = projects.as_slice() else {
        return Err("three projects".into());
    };
    let person = |email: &'static str| {
        sqlx::query_scalar::<_, Uuid>(r#"SELECT _id FROM "User" WHERE email = $1"#)
            .bind(email)
            .fetch_one(&pool)
    };
    let (adas_id, graces_id) = (person(ada).await?, person(grace).await?);
    for (project, team, joins) in [
        (shop, "Members", adas_id),
        (shop, "Members", graces_id),
        (blog, "Members", graces_id),
        (blog, "Owners", adas_id),
        (docs, "Members", graces_id),
        (docs, "Members", adas_id),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (version, "teamId", "projectId", "userId",
                   "hasAcceptedInvitation")
               SELECT 1, _id, "projectId", $3, true FROM "Team"
               WHERE "projectId"::text = $1 AND name = $2"#,
        )
        .bind(project.as_str())
        .bind(team)
        .bind(joins)
        .execute(&pool)
        .await?;
    }
    // Both are on call in Shop, own a monitor and an open incident, and more.
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    let open = json!({ "projectId": shop, "order": 1, "isResolvedState": false });
    let state = put(&mut conn, "IncidentState", open).await?;
    let incident = json!({ "projectId": shop, "currentIncidentStateId": state });
    let incident = put(&mut conn, "Incident", incident).await?;
    for person in [adas_id, graces_id] {
        for table in NAMED_IN {
            let mut row = json!({ "projectId": shop, "userId": person });
            if table.starts_with("Incident") {
                row["incidentId"] = json!(incident);
            }
            put(&mut conn, table, row).await?;
        }
    }
    sqlx::query("SET session_replication_role = origin")
        .execute(&mut *conn)
        .await?;
    drop(conn);
    // Each opens each project: what they may do there is kept for their next request.
    for person in [adas_id, graces_id] {
        for project in [shop, blog, docs] {
            assert!(server.answers(person, project).await?);
        }
        assert_eq!(named_in(&pool, person, shop).await?, NAMED_IN);
    }

    cloud.router = server.router.clone();
    let left =
        |email: &str| json!({ "installationId": INSTALLATION, "role": "NONE", "userEmail": email });
    let mut still_there = left(ada);
    still_there["role"] = json!("MEMBER");
    for changes_nothing in [still_there, left("not an address"), left("bo@acme.test")] {
        let told = cloud.webhook("marketplace.member.changed", changes_nothing);
        assert_eq!(told.await?, StatusCode::OK);
        assert!(server.answers(adas_id, blog).await?);
    }
    let seat_counts = || {
        sqlx::query_scalar::<_, String>(
            r#"SELECT payload->'data'->>'projectId' FROM ou_jobs
               WHERE payload->>'jobName' = 'TeamMember:SyncSubscriptionSeats' ORDER BY id"#,
        )
        .fetch_all(&pool)
    };
    assert!(seat_counts().await?.is_empty());

    // Ada leaves while the database refuses to take her out of Blog: she is out of Docs all the
    // same, stays in Shop as its last owner, and Vercel is asked to tell it again.
    cloud
        .change(
            r#"CREATE FUNCTION refused() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql"#,
        )
        .await?;
    let blog_id = blog.as_str().ok_or("a project")?;
    let of_blog = format!(
        r#"CREATE TRIGGER refused BEFORE UPDATE OR DELETE ON "TeamMember" FOR EACH ROW
           WHEN (OLD."projectId" = '{blog_id}') EXECUTE FUNCTION refused()"#
    );
    sqlx::query(sqlx::AssertSqlSafe(of_blog))
        .execute(&pool)
        .await?;
    let told = cloud.webhook("marketplace.member.changed", left("Ada@acme.test"));
    assert_eq!(told.await?, StatusCode::SERVICE_UNAVAILABLE);
    assert!(server.answers(adas_id, shop).await?);
    assert!(server.answers(adas_id, blog).await?);
    assert!(!server.answers(adas_id, docs).await?);
    assert_eq!(seat_counts().await?, [docs.as_str().unwrap_or_default()]);
    cloud
        .change(r#"DROP TRIGGER refused ON "TeamMember""#)
        .await?;
    let told = cloud.webhook("marketplace.member.changed", left(ada));
    assert_eq!(told.await?, StatusCode::OK);
    assert!(!server.answers(adas_id, blog).await?);
    assert!(server.answers(adas_id, shop).await?);
    assert_eq!(named_in(&pool, adas_id, shop).await?, NAMED_IN);

    // Grace leaves: she is out of Shop, with all that was hers there, and stays in the two she
    // is the last owner of.
    let told = cloud.webhook("marketplace.member.changed", left(grace));
    assert_eq!(told.await?, StatusCode::OK);
    assert!(!server.answers(graces_id, shop).await?);
    assert!(named_in(&pool, graces_id, shop).await?.is_empty());
    assert!(server.answers(graces_id, blog).await?);
    assert!(server.answers(graces_id, docs).await?);
    let of = |email: &str, team: &str| (email.to_string(), team.to_string(), true);
    let everybody = |email: &str| vec![of(email, "Members"), of(email, "Owners")];
    assert_eq!(cloud.members_of(shop).await?, everybody(ada));
    assert_eq!(cloud.members_of(blog).await?, everybody(grace));
    assert_eq!(cloud.members_of(docs).await?, everybody(grace));
    let counted = seat_counts().await?;
    for project in [shop, blog, docs] {
        assert!(counted.iter().any(|id| project == id), "{counted:?}");
    }
    Ok(())
}

/// A trigger that refuses every change of `action` to `table`.
async fn refuse(cloud: &Cloud, action: &str, table: &str) -> TestResult {
    cloud
        .change(
            r#"CREATE OR REPLACE FUNCTION refused() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql"#,
        )
        .await?;
    let sql = format!(
        r#"CREATE TRIGGER refused BEFORE {action} ON "{table}" FOR EACH ROW EXECUTE FUNCTION refused()"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&cloud.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_lock_valkey_cannot_give_bills_nobody_and_fails_the_run() -> TestResult {
    use fred::interfaces::ClientLike;
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Valkey not reached.
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    client.quit().await?;
    let cloud = Cloud::made(&pool, &settings(), Arc::new(Semaphore::new(client)), None).await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    let failed = cloud.run("Marketplace:VercelBilling").await;
    let said = failed.err().ok_or("billed")?.to_string();
    assert!(said.contains("could not be asked for"), "{said}");
    assert!(cloud.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_installation_no_longer_as_a_run_found_it_is_left_alone() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    let billing = cloud.provider.billing();
    let found = billing
        .find_installation(INSTALLATION)
        .await?
        .ok_or("installed")?;
    // An uninstall to finish, of a team still installed: nothing is done.
    let records = &NewProjects::on(pool.clone()).records;
    billing.finish_deletion(records, &found).await?;
    assert_eq!(cloud.installation().await?["status"], json!("Active"));
    // Nor is a team that is gone billed.
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET "deletedAt" = NOW()"#)
        .await?;
    billing.bill_installation(&found).await?;
    assert!(cloud.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn what_billing_cannot_write_down_fails_the_run_and_is_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    refuse(&cloud, "UPDATE", "VercelMarketplaceInstallation").await?;
    // The running totals are sent; when they were, and why the run failed, cannot be kept.
    assert!(cloud.run("Marketplace:VercelBilling").await.is_err());
    assert_eq!(cloud.asked().len(), 1);
    assert_eq!(cloud.installation().await?["lastBillingError"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_resource_deleted_ends_whatever_cannot_be_turned_off() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "").await?;
    let blog = cloud.add("Blog", "").await?;
    // The shop's key cannot be turned off; the blog's row never said which key it has, and is
    // suspended, its invoice unpaid: it is not billed again.
    refuse(&cloud, "UPDATE", "TelemetryIngestionKey").await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET details = NULL, status = 'Suspended'
           WHERE "externalSubscriptionId" = $1"#,
    )
    .bind(blog["id"].as_str())
    .execute(&pool)
    .await?;
    for resource in [&shop, &blog] {
        let id = resource["id"].as_str().ok_or("an ID")?;
        let path = format!("installations/{INSTALLATION}/resources/{id}");
        let (status, answer) = cloud
            .call(&adas(), Method::DELETE, &path, json!({}))
            .await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        let purchase = cloud.purchase(resource).await?;
        assert_eq!(purchase["status"], json!("Cancelled"));
        assert_eq!(purchase["projectId"], Value::Null);
    }
    // Only the shop's last hour is billed.
    let reports: Vec<String> = sqlx::query_scalar(
        r#"SELECT s."externalSubscriptionId" FROM "MarketplaceUsageReport" r
           JOIN "MarketplaceSubscription" s ON s._id = r."marketplaceSubscriptionId""#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        reports.iter().all(|resource| shop["id"] == json!(resource)),
        "{reports:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_uninstall_invoiced_past_now_sends_no_final_invoice() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    cloud
        .change(
            r#"UPDATE "VercelMarketplaceInstallation" SET "invoicedUntil" = NOW() + INTERVAL '1 hour'"#,
        )
        .await?;
    let path = format!("installations/{INSTALLATION}");
    cloud
        .call(&vercels_own(), Method::DELETE, &path, json!({}))
        .await?;
    until(&cloud, "Deleted").await?;
    let asked: Vec<String> = cloud.asked().into_iter().map(|seen| seen.uri).collect();
    assert_eq!(
        asked,
        [format!("/v1/installations/{INSTALLATION}/billing/finalize")]
    );
    Ok(())
}

#[tokio::test]
async fn vercel_not_reached_fails_the_run_and_says_so_on_the_team() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let closed = fake_marketplace::closed_origin().await?;
    let cloud = Cloud::made(
        &pool,
        &settings(),
        Arc::new(Semaphore::in_process()),
        Some(closed),
    )
    .await?;
    cloud.install().await?;
    cloud.add("Shop", "").await?;
    assert!(cloud.run("Marketplace:VercelBilling").await.is_err());
    let error = cloud.installation().await?["lastBillingError"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        error.starts_with("Vercel could not be reached: "),
        "{error}"
    );
    Ok(())
}

/// What OneUptime Cloud's billing hooks run with, calling Vercel at `vercel_at`.
fn hook_runtime(cloud: &Cloud, vercel_at: &str) -> Arc<BillingHookRuntimeCell> {
    let env = EnvSource::from_pairs(settings());
    let access = VercelHookAccess {
        api: VercelMarketplaceApi::new(marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT))
            .with_base_url(vercel_at),
        encryption_secret: SECRET.to_string(),
        previous_encryption_secret: None,
    };
    assert!(!format!("{access:?}").contains(SECRET));
    Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(cloud.pool.clone()),
        provider: None,
        cache: None,
        semaphore: Arc::clone(&cloud.semaphore),
        plans: subscription_plans_from_env(&env),
        vercel: Some(Arc::new(access)),
        ..BillingHookRuntime::default()
    }))
}

/// OneUptime Cloud's records' service with its billing hooks, calling Vercel at `vercel_at`.
fn deleting_service(cloud: &Cloud, vercel_at: &str) -> Fallible<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, hook_runtime(cloud, vercel_at))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(cloud.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Deletes the project `purchase` pays for, as the Dashboard's delete reaches the service.
async fn delete_project_of(service: &PgService, purchase: &Value) -> TestResult {
    let table = find_table("Project").ok_or("the Project table")?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), purchase["projectId"].clone());
    service
        .delete_by(table, DeleteBy::new(query, InteractionProps::root()))
        .await?;
    Ok(())
}

/// A resource's project deleted in OneUptime: the resource is deleted on Vercel with the
/// installation's token - which takes its environment variables out of the connected
/// projects - its purchase is Cancelled and its connected projects forgotten
/// (`VercelMarketplaceResources.onProjectDeleted`). One Vercel will not delete is left to the
/// team's dashboard, and one ended already is not sent again.
#[tokio::test]
async fn a_resource_whose_project_is_deleted_is_deleted_on_vercel() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let resource = cloud.add("Production", "key-deleted").await?;
    let purchase = cloud.purchase(&resource).await?;
    sqlx::query(
        r#"INSERT INTO "VercelMarketplaceConnection" (_id, version, "marketplaceSubscriptionId",
               "projectId", "vercelProjectId")
           VALUES ($1, 1, $2::uuid, $3::uuid, 'prj_web')"#,
    )
    .bind(Uuid::new_v4())
    .bind(purchase["_id"].as_str())
    .bind(purchase["projectId"].as_str())
    .execute(&pool)
    .await?;
    let service = deleting_service(&cloud, &cloud.vercel.serve().await?)?;
    // Installing and adding a resource ask Vercel nothing: what it is asked from here on is
    // the delete's.
    assert!(cloud.asked().is_empty());
    cloud.vercel.answer(204, "");

    delete_project_of(&service, &purchase).await?;

    let asked = cloud.asked();
    let resource_id = resource["id"].as_str().ok_or("a resource ID")?;
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].method, "DELETE");
    assert_eq!(
        asked[0].uri,
        format!("/v1/installations/{INSTALLATION}/resources/{resource_id}")
    );
    assert_eq!(
        asked[0].header("authorization"),
        format!("Bearer {ACCESS_TOKEN}")
    );
    let ended = cloud.purchase(&resource).await?;
    assert_eq!(
        (
            &ended["status"],
            &ended["externalState"],
            &ended["projectId"]
        ),
        (&json!("Cancelled"), &json!("project-deleted"), &Value::Null)
    );
    let connections: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "VercelMarketplaceConnection" WHERE "marketplaceSubscriptionId" = $1::uuid"#,
    )
    .bind(purchase["_id"].as_str())
    .fetch_one(&pool)
    .await?;
    assert_eq!(connections, 0);

    // Vercel refuses: the project is deleted all the same, and the team deletes it there.
    let refused = cloud.add("Staging", "key-refused").await?;
    let refused_purchase = cloud.purchase(&refused).await?;
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );
    cloud
        .vercel
        .answer_json(500, json!({ "error": { "code": "internal" } }));
    delete_project_of(&service, &refused_purchase).await?;
    assert_eq!(cloud.asked().len(), 1);
    assert_eq!(
        cloud.purchase(&refused).await?["status"],
        json!("Cancelled")
    );

    // Vercel no longer has it: it is gone already, and the project is deleted all the same.
    let gone = cloud.add("Gone", "key-gone").await?;
    let gone_purchase = cloud.purchase(&gone).await?;
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );
    cloud
        .vercel
        .answer_json(404, json!({ "error": { "code": "not_found" } }));
    delete_project_of(&service, &gone_purchase).await?;
    assert_eq!(cloud.asked().len(), 1);
    assert_eq!(cloud.purchase(&gone).await?["status"], json!("Cancelled"));

    // Ended by Vercel already: nothing is sent.
    let ended_by_vercel = cloud.add("Preview", "key-ended").await?;
    let ended_purchase = cloud.purchase(&ended_by_vercel).await?;
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled' WHERE _id = $1::uuid"#,
    )
    .bind(ended_purchase["_id"].as_str())
    .execute(&pool)
    .await?;
    delete_project_of(&service, &ended_purchase).await?;
    assert!(cloud.asked().is_empty());

    // Its connected projects cannot be forgotten: said, and the project is deleted all the
    // same.
    let unforgotten = cloud.add("Edge", "key-unforgotten").await?;
    let unforgotten_purchase = cloud.purchase(&unforgotten).await?;
    sqlx::query(
        r#"INSERT INTO "VercelMarketplaceConnection" (_id, version, "marketplaceSubscriptionId",
               "projectId", "vercelProjectId")
           VALUES ($1, 1, $2::uuid, $3::uuid, 'prj_edge')"#,
    )
    .bind(Uuid::new_v4())
    .bind(unforgotten_purchase["_id"].as_str())
    .bind(unforgotten_purchase["projectId"].as_str())
    .execute(&pool)
    .await?;
    refuse(&cloud, "DELETE", "VercelMarketplaceConnection").await?;
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );
    delete_project_of(&service, &unforgotten_purchase).await?;
    assert!(cloud.asked().is_empty());
    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Project" WHERE _id = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(unforgotten_purchase["projectId"].as_str())
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0, "the project is deleted");

    // An installation without a token it can be called with: nothing is sent.
    let tokenless = cloud.add("Docs", "key-tokenless").await?;
    let tokenless_purchase = cloud.purchase(&tokenless).await?;
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET "accessToken" = NULL"#)
        .await?;
    delete_project_of(&service, &tokenless_purchase).await?;
    assert!(cloud.asked().is_empty());
    assert_eq!(
        cloud.purchase(&tokenless).await?["status"],
        json!("Cancelled")
    );
    Ok(())
}

/// The Vercel plan of `resource`'s purchase.
async fn plan_of(cloud: &Cloud, resource: &Value) -> Fallible<Value> {
    Ok(cloud.purchase(resource).await?["externalPlanId"].clone())
}

/// A resource's project moved to another plan in OneUptime (Change Plan, which tells the
/// marketplace billing): the purchase's plan follows, and Vercel is told the resource changed,
/// so the team's dashboard shows the new plan (`VercelMarketplaceResources.onPlanChanged`). The
/// same plan again, a plan Vercel does not sell, another marketplace's project and an ended
/// resource send nothing; Vercel not taking the news moves the plan all the same.
#[tokio::test]
async fn a_resource_whose_project_changes_plan_changes_plan_on_vercel() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let resource = cloud.add("Production", "key-plan").await?;
    let resource_id = resource["id"].as_str().ok_or("a resource ID")?;
    let purchase = cloud.purchase(&resource).await?;
    assert_eq!(purchase["externalPlanId"], json!("growth"));
    let project = Uuid::parse_str(purchase["projectId"].as_str().ok_or("a project")?)?;
    let runtime = hook_runtime(&cloud, &cloud.vercel.serve().await?);
    let changes = MarketplacePlanChanges::new(Arc::clone(&runtime));
    assert!(
        cloud.asked().is_empty(),
        "adding a resource asks Vercel nothing"
    );

    changes
        .after_marketplace_plan_change(project, "Vercel", "price_free_monthly")
        .await;
    assert_eq!(plan_of(&cloud, &resource).await?, json!("free"));
    let asked = cloud.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].method.as_str(), asked[0].uri.as_str()),
        (
            "POST",
            format!("/v1/installations/{INSTALLATION}/events").as_str()
        )
    );
    assert_eq!(
        asked[0].json(),
        json!({ "event": { "type": "resource.updated", "resourceId": resource_id } })
    );
    assert_eq!(
        asked[0].header("authorization"),
        format!("Bearer {ACCESS_TOKEN}")
    );

    // The same plan, yearly, is the same plan on Vercel; Enterprise is priced by agreement and
    // not sold there; an AWS purchase's project needs no telling.
    for (marketplace, plan) in [
        ("Vercel", "price_free_yearly"),
        ("Vercel", "price_enterprise_monthly"),
        ("AWS", "price_growth_monthly"),
    ] {
        changes
            .after_marketplace_plan_change(project, marketplace, plan)
            .await;
        assert!(cloud.asked().is_empty(), "{marketplace} {plan}");
        assert_eq!(plan_of(&cloud, &resource).await?, json!("free"));
    }

    // Vercel does not take the news: the resource's plan moves all the same.
    cloud
        .vercel
        .answer_json(500, json!({ "error": { "code": "internal" } }));
    changes
        .after_marketplace_plan_change(project, "Vercel", "price_growth_monthly")
        .await;
    assert_eq!(cloud.asked().len(), 1);
    assert_eq!(plan_of(&cloud, &resource).await?, json!("growth"));

    // An ended resource keeps its plan; nor is anything changed while billing is off.
    let mut off = runtime.get();
    off.is_billing_enabled = false;
    runtime.set(off);
    changes
        .after_marketplace_plan_change(project, "Vercel", "price_free_monthly")
        .await;
    assert_eq!(plan_of(&cloud, &resource).await?, json!("growth"));
    let mut on = runtime.get();
    on.is_billing_enabled = true;
    runtime.set(on);
    // The database will not take the new plan: said in the log, and Vercel is told nothing.
    refuse(&cloud, "UPDATE", "MarketplaceSubscription").await?;
    changes
        .after_marketplace_plan_change(project, "Vercel", "price_free_monthly")
        .await;
    assert_eq!(plan_of(&cloud, &resource).await?, json!("growth"));
    assert!(cloud.asked().is_empty());
    cloud
        .change(r#"DROP TRIGGER refused ON "MarketplaceSubscription""#)
        .await?;
    cloud
        .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
        .await?;
    changes
        .after_marketplace_plan_change(project, "Vercel", "price_free_monthly")
        .await;
    assert_eq!(plan_of(&cloud, &resource).await?, json!("growth"));
    assert!(cloud.asked().is_empty());
    Ok(())
}

/// How many records of `table` a project has.
async fn count_in(cloud: &Cloud, table: &str, project: &Value) -> Fallible<i64> {
    let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1::uuid"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project.as_str())
        .fetch_one(&cloud.pool)
        .await?)
}

/// A resource is added with its status page (`createStatusPage`, on unless turned off): a
/// public page named after it, made as the Dashboard makes one - with the recommended colours
/// of its uptime bars - by the person who added it, and kept on the resource, so a provisioning
/// Vercel sends again makes no second one. Turned off, none is made.
#[tokio::test]
async fn a_resource_is_added_with_its_public_status_page() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let settings_left_out = json!({ "monitorProductionDomains": true });
    let shop = cloud
        .add_with("Shop", "key-page", settings_left_out.clone())
        .await?;
    let purchase = cloud.purchase(&shop).await?;
    let project = &purchase["projectId"];
    let page_id = purchase["details"]["statusPageId"]
        .as_str()
        .ok_or("the resource's status page")?;
    let page = cloud
        .row("StatusPage", &format!("_id = '{page_id}'"))
        .await?;
    assert_eq!(
        (
            &page["name"],
            &page["pageTitle"],
            &page["isPublicStatusPage"],
            &page["projectId"],
            &page["createdByUserId"],
        ),
        (
            &json!("Shop"),
            &json!("Shop"),
            &json!(true),
            project,
            &purchase["linkedByUserId"],
        )
    );
    let rules: Vec<(f64, String)> = sqlx::query_as(
        r#"SELECT "uptimePercentGreaterThanOrEqualTo"::float8, "barColor"
           FROM "StatusPageHistoryChartBarColorRule"
           WHERE "statusPageId" = $1::uuid ORDER BY "order""#,
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rules,
        vec![
            (100.0, "#22c55e".to_string()),
            (99.0, "#fde047".to_string()),
            (95.0, "#c2410c".to_string()),
            (0.0, "#7f1d1d".to_string()),
        ]
    );

    // Vercel sends the provisioning again: the same resource, still one page.
    let again = cloud
        .add_with("Shop", "key-page", settings_left_out)
        .await?;
    assert_eq!(again["id"], shop["id"]);
    assert_eq!(count_in(&cloud, "StatusPage", project).await?, 1);

    // Turned off: the resource is added without one.
    let blog = cloud
        .add_with("Blog", "key-blog", json!({ "createStatusPage": "false" }))
        .await?;
    let without = cloud.purchase(&blog).await?;
    assert_eq!(without["details"]["statusPageId"], Value::Null);
    assert_eq!(
        count_in(&cloud, "StatusPage", &without["projectId"]).await?,
        0
    );

    // A page the records will not make: said in the log, and the resource is added all the
    // same.
    refuse(&cloud, "INSERT", "StatusPage").await?;
    let docs = cloud.add_with("Docs", "key-docs", json!({})).await?;
    assert!(docs["secrets"].is_array(), "{docs}");
    let unmade = cloud.purchase(&docs).await?;
    assert_eq!(unmade["status"], json!("Active"));
    assert_eq!(unmade["details"]["statusPageId"], Value::Null);
    Ok(())
}

/// While Status Pages is switched off on the server, a resource is added without its status
/// page, and the log says why.
#[tokio::test]
async fn a_resource_added_while_status_pages_are_off_has_no_status_page() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut off = settings();
    off.push(("SERVER_PRODUCTS", "monitors"));
    let cloud = Cloud::with_records(&pool, &off).await?;
    cloud.install().await?;
    let shop = cloud.add_with("Shop", "key-off", json!({})).await?;
    assert!(shop["secrets"].is_array(), "{shop}");
    let purchase = cloud.purchase(&shop).await?;
    assert_eq!(purchase["status"], json!("Active"));
    assert_eq!(purchase["details"]["statusPageId"], Value::Null);
    assert_eq!(
        count_in(&cloud, "StatusPage", &purchase["projectId"]).await?,
        0
    );
    Ok(())
}

/// Vercel says the Vercel project `project` (`name`) was connected to `resource`, with its
/// production domain when it has one.
async fn connect(
    cloud: &Cloud,
    resource: &Value,
    project: &str,
    name: &str,
    domain: Option<&str>,
) -> Fallible<StatusCode> {
    let mut payload = json!({
        "installationId": INSTALLATION,
        "resourceId": resource["id"],
        "project": { "id": project, "name": name },
    });
    if let Some(domain) = domain {
        payload["productionDomain"] = json!(domain);
    }
    cloud
        .webhook("integration-resource.project-connected", payload)
        .await
}

/// The connected project's row, as JSON (`Value::Null` when there is none).
async fn connection_of(cloud: &Cloud, project: &str) -> Fallible<Value> {
    let condition = format!(r#""vercelProjectId" = '{project}'"#);
    cloud.row("VercelMarketplaceConnection", &condition).await
}

/// The project's monitors that are not deleted, by name.
async fn monitors_in(cloud: &Cloud, project: &Value) -> Fallible<Vec<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT to_jsonb(m) FROM "Monitor" m
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY name"#,
    )
    .bind(project.as_str())
    .fetch_all(&cloud.pool)
    .await?)
}

/// A Vercel project connected to a resource gets a website monitor of its production domain,
/// made as the Dashboard makes one, and put on the resource's status page; the same webhook
/// sent again makes no second one, and disconnecting the project deletes its monitor
/// (`VercelMarketplaceMonitors.onProjectConnected`, `onProjectDisconnected`).
#[tokio::test]
async fn a_connected_projects_production_domain_is_watched_on_the_status_page() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let shop = cloud.add_with("Shop", "key-shop", json!({})).await?;
    let purchase = cloud.purchase(&shop).await?;
    let project = purchase["projectId"].clone();
    let page = purchase["details"]["statusPageId"].clone();
    assert!(page.is_string(), "{purchase}");

    let status = connect(
        &cloud,
        &shop,
        "prj_web",
        "web",
        Some(" HTTPS://Web.Acme.Test/ "),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let connection = connection_of(&cloud, "prj_web").await?;
    assert_eq!(
        (
            &connection["productionDomain"],
            &connection["vercelProjectName"],
            &connection["projectId"],
            &connection["marketplaceSubscriptionId"],
        ),
        (
            &json!("web.acme.test"),
            &json!("web"),
            &project,
            &purchase["_id"]
        )
    );
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 1, "{monitors:?}");
    let monitor = &monitors[0];
    assert_eq!(monitor["_id"], connection["monitorId"]);
    assert_eq!(
        (
            &monitor["name"],
            &monitor["monitorType"],
            &monitor["description"]
        ),
        (
            &json!("web"),
            &json!("Website"),
            &json!(
                "The production domain of the Vercel project web, watched from Vercel Marketplace."
            )
        )
    );
    let steps = monitor["monitorSteps"].to_string();
    assert!(steps.contains("https://web.acme.test"), "{steps}");
    assert!(steps.contains("Check if web is online"), "{steps}");
    let shown = cloud
        .row(
            "StatusPageResource",
            &format!(
                r#""monitorId" = '{}'"#,
                monitor["_id"].as_str().unwrap_or_default()
            ),
        )
        .await?;
    assert_eq!(
        (
            &shown["statusPageId"],
            &shown["displayName"],
            &shown["showCurrentStatus"],
            &shown["showUptimePercent"],
            &shown["showStatusHistoryChart"],
        ),
        (
            &page,
            &json!("web"),
            &json!(true),
            &json!(true),
            &json!(true)
        )
    );

    // Sent again, with the name Vercel gives now: the same connection, the same monitor.
    connect(&cloud, &shop, "prj_web", "web-app", None).await?;
    let again = connection_of(&cloud, "prj_web").await?;
    assert_eq!(
        (
            &again["_id"],
            &again["monitorId"],
            &again["vercelProjectName"],
            &again["productionDomain"]
        ),
        (
            &connection["_id"],
            &connection["monitorId"],
            &json!("web-app"),
            &json!("web.acme.test")
        )
    );
    assert_eq!(monitors_in(&cloud, &project).await?.len(), 1);
    assert!(cloud.asked().is_empty(), "nothing is asked of Vercel");

    // Disconnected: its monitor is deleted and the connection forgotten - and again, or for a
    // resource that is not this server's, nothing happens.
    let disconnected = json!({
        "installationId": INSTALLATION,
        "resourceId": shop["id"],
        "project": { "id": "prj_web" },
    });
    for payload in [
        disconnected.clone(),
        disconnected,
        json!({ "installationId": INSTALLATION, "resourceId": "elsewhere", "projectId": "prj_web" }),
    ] {
        let status = cloud
            .webhook("integration-resource.project-disconnected", payload)
            .await?;
        assert_eq!(status, StatusCode::OK);
    }
    assert!(monitors_in(&cloud, &project).await?.is_empty());
    assert_eq!(connection_of(&cloud, "prj_web").await?, Value::Null);
    Ok(())
}

/// A project connected before its first production deployment has no domain yet: its monitor
/// is made at that deployment, from the domains Vercel lists for the project
/// (`onProductionDeployment`, `getProductionDomain`). A preview, a deployment of another
/// installation's project, and Vercel not answering make none; one made already is not made
/// again.
#[tokio::test]
async fn a_project_without_a_domain_is_watched_from_its_first_production_deployment() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let shop = cloud.add("Shop", "key-deploy").await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();
    connect(&cloud, &shop, "prj_shop", "shop", None).await?;
    assert_eq!(
        connection_of(&cloud, "prj_shop").await?["productionDomain"],
        Value::Null
    );
    assert!(monitors_in(&cloud, &project).await?.is_empty());

    let deployed = |kind: &'static str, payload: Value| cloud.webhook(kind, payload);
    // A preview, and a production deployment Vercel says is another installation's.
    deployed(
        "deployment.ready",
        json!({ "target": "preview", "project": { "id": "prj_shop" } }),
    )
    .await?;
    deployed(
        "deployment.succeeded",
        json!({ "target": "production", "project": { "id": "prj_shop" },
                "integrations": [{ "installationId": "icfg_other" }] }),
    )
    .await?;
    assert!(cloud.asked().is_empty());

    // Vercel does not answer: said in the log, and the next deployment tries again.
    cloud.vercel.answer(503, "try later");
    let production = json!({
        "target": "production",
        "project": { "id": "prj_shop" },
        "integrations": [{ "installationId": INSTALLATION,
                           "resources": [{ "externalResourceId": shop["id"] }] }],
    });
    assert_eq!(
        deployed("deployment.succeeded", production.clone()).await?,
        StatusCode::OK
    );
    assert_eq!(cloud.asked().len(), 1);
    assert!(monitors_in(&cloud, &project).await?.is_empty());

    cloud.vercel.answer_json(
        200,
        json!({ "domains": [
            { "name": "shop.vercel.app", "verified": true },
            { "name": "Shop.Acme.Test", "verified": true },
        ] }),
    );
    deployed("deployment.succeeded", production).await?;
    let asked = cloud.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].method, "GET");
    assert_eq!(
        asked[0].uri,
        "/v9/projects/prj_shop/domains?production=true&verified=true&redirects=false&order=ASC&limit=100"
    );
    assert_eq!(
        asked[0].header("authorization"),
        format!("Bearer {ACCESS_TOKEN}")
    );
    assert_eq!(
        connection_of(&cloud, "prj_shop").await?["productionDomain"],
        json!("shop.acme.test")
    );
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 1);
    assert!(monitors[0]["monitorSteps"]
        .to_string()
        .contains("https://shop.acme.test"));

    // Promoted again: watched already, and Vercel is not asked.
    deployed(
        "deployment.promoted",
        json!({ "project": { "id": "prj_shop" }, "installationIds": [INSTALLATION] }),
    )
    .await?;
    assert!(cloud.asked().is_empty());
    assert_eq!(monitors_in(&cloud, &project).await?.len(), 1);
    Ok(())
}

/// A resource whose **Monitor production domains** setting is off gets no monitors; turning
/// it on makes the ones still missing (`addMissingMonitors`), once.
#[tokio::test]
async fn turning_monitor_production_domains_on_watches_the_projects_connected_meanwhile(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let off = json!({ "createStatusPage": false, "monitorProductionDomains": false });
    let blog = cloud.add_with("Blog", "key-off", off).await?;
    let project = cloud.purchase(&blog).await?["projectId"].clone();
    connect(&cloud, &blog, "prj_blog", "blog", Some("blog.acme.test")).await?;
    assert!(connection_of(&cloud, "prj_blog").await?.is_object());
    assert!(monitors_in(&cloud, &project).await?.is_empty());

    let path = format!(
        "installations/{INSTALLATION}/resources/{}",
        blog["id"].as_str().unwrap_or_default()
    );
    let on = json!({ "metadata": { "monitorProductionDomains": true } });
    for _ in 0..2 {
        let (status, answer) = cloud
            .call(&adas(), Method::PATCH, &path, on.clone())
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 1, "{monitors:?}");
    assert_eq!(
        connection_of(&cloud, "prj_blog").await?["monitorId"],
        monitors[0]["_id"]
    );
    Ok(())
}

/// Concurrent webhooks for the same Vercel connection serialize under the per-connection lock so
/// only one monitor is ever created, and if a connection is claimed or removed before the
/// conditional `UPDATE` attaches the monitor, the newly created monitor is deleted instead of
/// being orphaned.
#[tokio::test]
async fn concurrent_monitor_creation_leaves_only_one_monitor_and_cleans_up_orphans() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let shop = cloud.add_with("Shop", "key-race", json!({})).await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();

    // Connect without a domain first, then fire concurrent deployment.succeeded and
    // deployment.ready webhooks for the same production deployment.
    connect(&cloud, &shop, "prj_race", "race", None).await?;
    for _ in 0..2 {
        cloud.vercel.answer_json(
            200,
            json!({ "domains": [{ "name": "race.acme.test", "verified": true }] }),
        );
    }
    let payload = json!({
        "target": "production",
        "project": { "id": "prj_race" },
        "integrations": [{
            "installationId": INSTALLATION,
            "resources": [{ "externalResourceId": shop["id"] }],
        }],
    });
    let (s1, s2) = tokio::join!(
        cloud.webhook("deployment.succeeded", payload.clone()),
        cloud.webhook("deployment.ready", payload),
    );
    assert_eq!(s1?, StatusCode::OK);
    assert_eq!(s2?, StatusCode::OK);
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(
        monitors.len(),
        1,
        "only one monitor must survive: {monitors:?}"
    );
    assert_eq!(
        connection_of(&cloud, "prj_race").await?["monitorId"],
        monitors[0]["_id"]
    );

    // Also race two concurrent project-connected webhooks for another project with a domain.
    let (c1, c2) = tokio::join!(
        connect(
            &cloud,
            &shop,
            "prj_conn_race",
            "conn",
            Some("conn.acme.test")
        ),
        connect(
            &cloud,
            &shop,
            "prj_conn_race",
            "conn",
            Some("conn.acme.test")
        ),
    );
    assert_eq!(c1?, StatusCode::OK);
    assert_eq!(c2?, StatusCode::OK);
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 2, "{monitors:?}");

    // Deterministic advisory-lock contention: hold the connection's advisory lock while a
    // webhook arrives, attach a monitorId before unlocking, and verify the waiting webhook sees
    // the already-attached monitor on re-read and creates no duplicate.
    connect(&cloud, &shop, "prj_lock_wait", "locked", None).await?;
    let lock_conn_id = connection_of(&cloud, "prj_lock_wait").await?["_id"]
        .as_str()
        .ok_or("connection id")?
        .to_string();
    let lock_key = format!("vercel-marketplace-monitor:{lock_conn_id}");
    let mut holder = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *holder)
        .await?;
    let existing_monitor_id = monitors[0]["_id"].as_str().ok_or("monitor id")?;
    let (wait_status, unlock_res) = tokio::join!(
        connect(
            &cloud,
            &shop,
            "prj_lock_wait",
            "locked",
            Some("locked.acme.test"),
        ),
        async {
            for _ in 0..200 {
                let waiting: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM pg_locks
                           WHERE locktype = 'advisory' AND NOT granted
                       )"#,
                )
                .fetch_one(&pool)
                .await?;
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            sqlx::query(
                r#"UPDATE "VercelMarketplaceConnection" SET "monitorId" = $1::uuid
                   WHERE "vercelProjectId" = 'prj_lock_wait'"#,
            )
            .bind(existing_monitor_id)
            .execute(&pool)
            .await?;
            sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                .bind(&lock_key)
                .execute(&mut *holder)
                .await?;
            Ok::<_, sqlx::Error>(())
        }
    );
    assert_eq!(wait_status?, StatusCode::OK);
    unlock_res?;
    assert_eq!(monitors_in(&cloud, &project).await?.len(), 2);

    // Deterministic conditional-UPDATE orphan cleanup: soft-delete the connection while the
    // monitor is being inserted so `UPDATE ... WHERE monitorId IS NULL AND deletedAt IS NULL`
    // affects 0 rows and deletes the just-created monitor.
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION test_soft_delete_conn_on_monitor_insert() RETURNS trigger AS $$
           BEGIN
               UPDATE "VercelMarketplaceConnection"
               SET "deletedAt" = NOW()
               WHERE "vercelProjectId" = 'prj_orphan_race' AND "deletedAt" IS NULL;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER test_soft_delete_conn_trig
           AFTER INSERT ON "Monitor"
           FOR EACH ROW EXECUTE FUNCTION test_soft_delete_conn_on_monitor_insert()"#,
    )
    .execute(&pool)
    .await?;
    let status = connect(
        &cloud,
        &shop,
        "prj_orphan_race",
        "orphan",
        Some("orphan.acme.test"),
    )
    .await?;
    sqlx::query(r#"DROP TRIGGER IF EXISTS test_soft_delete_conn_trig ON "Monitor""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DROP FUNCTION IF EXISTS test_soft_delete_conn_on_monitor_insert()"#)
        .execute(&pool)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(
        monitors.len(),
        2,
        "orphaned monitor must be deleted: {monitors:?}"
    );
    let orphan_row = connection_of(&cloud, "prj_orphan_race").await?;
    assert_eq!(orphan_row["monitorId"], Value::Null);
    Ok(())
}

/// Reconnecting a soft-deleted `VercelMarketplaceConnection` clears its stale `monitorId`,
/// `productionDomain`, and `vercelProjectName` so a fresh monitor is created instead of
/// keeping the old deleted monitor ID forever.
#[tokio::test]
async fn reconnecting_a_soft_deleted_connection_clears_stale_monitor_and_domain() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let shop = cloud.add_with("Shop", "key-revive", json!({})).await?;
    let project = cloud.purchase(&shop).await?["projectId"].clone();

    connect(
        &cloud,
        &shop,
        "prj_revive",
        "old-web",
        Some("old.acme.test"),
    )
    .await?;
    let initial = connection_of(&cloud, "prj_revive").await?;
    let old_monitor_id = initial["monitorId"].clone();
    assert!(old_monitor_id.is_string());

    // Simulate a soft-deleted connection whose old monitor was removed.
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE _id = $1::uuid"#)
        .bind(old_monitor_id.as_str())
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "VercelMarketplaceConnection" SET "deletedAt" = NOW()
           WHERE "vercelProjectId" = 'prj_revive'"#,
    )
    .execute(&pool)
    .await?;

    // Reconnecting without a domain must clear stale monitorId, productionDomain, and name.
    assert_eq!(
        connect(&cloud, &shop, "prj_revive", "new-web", None).await?,
        StatusCode::OK
    );
    let revived_nodomain = connection_of(&cloud, "prj_revive").await?;
    assert_eq!(revived_nodomain["deletedAt"], Value::Null);
    assert_eq!(revived_nodomain["monitorId"], Value::Null);
    assert_eq!(revived_nodomain["productionDomain"], Value::Null);
    assert_eq!(revived_nodomain["vercelProjectName"], json!("new-web"));
    assert!(monitors_in(&cloud, &project).await?.is_empty());

    // Soft-delete again with a stale monitorId and domain, then reconnect with a new domain:
    // a brand-new monitor must be created for the new domain.
    let stale_id = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "VercelMarketplaceConnection"
           SET "deletedAt" = NOW(), "monitorId" = $1, "productionDomain" = 'stale.acme.test'
           WHERE "vercelProjectId" = 'prj_revive'"#,
    )
    .bind(stale_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        connect(
            &cloud,
            &shop,
            "prj_revive",
            "fresh-web",
            Some("fresh.acme.test"),
        )
        .await?,
        StatusCode::OK
    );
    let revived = connection_of(&cloud, "prj_revive").await?;
    assert_eq!(revived["deletedAt"], Value::Null);
    assert_eq!(revived["productionDomain"], json!("fresh.acme.test"));
    assert_eq!(revived["vercelProjectName"], json!("fresh-web"));
    assert_ne!(revived["monitorId"], json!(stale_id.to_string()));
    assert_ne!(revived["monitorId"], Value::Null);
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 1, "{monitors:?}");
    assert_eq!(monitors[0]["_id"], revived["monitorId"]);
    assert!(monitors[0]["monitorSteps"]
        .to_string()
        .contains("https://fresh.acme.test"));
    Ok(())
}

/// No monitor is made where none can be: while the server has Monitors switched off, in a
/// project without the statuses and severities a monitor's criteria need, for a resource that
/// ended, or on a server without its records. While Status Pages is switched off, or the page
/// takes no more monitors, the monitor is made and put on no page. Each is said in the log,
/// and the webhook is acknowledged.
#[tokio::test]
async fn a_monitor_is_made_only_where_the_server_and_the_project_can_have_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let with_page = |name, key| cloud.add_with(name, key, json!({}));

    // Monitors switched off: the connection is remembered, with no monitor.
    let mut monitors_off = settings();
    monitors_off.push(("SERVER_PRODUCTS", "status-pages"));
    let without_monitors = Cloud::with_records(&pool, &monitors_off).await?;
    let first = with_page("One", "key-1").await?;
    let project = cloud.purchase(&first).await?["projectId"].clone();
    connect(
        &without_monitors,
        &first,
        "prj_1",
        "one",
        Some("one.acme.test"),
    )
    .await?;
    assert!(connection_of(&cloud, "prj_1").await?.is_object());
    assert!(monitors_in(&cloud, &project).await?.is_empty());
    // Its production deployment, its domain known already: still none while Monitors is off.
    let deployed = json!({ "target": "production", "project": { "id": "prj_1" } });
    without_monitors
        .webhook("deployment.succeeded", deployed)
        .await?;
    assert!(monitors_in(&cloud, &project).await?.is_empty());
    assert!(
        without_monitors.asked().is_empty(),
        "the domain is not looked up"
    );
    // Disconnected with no monitor: the connection is forgotten.
    let disconnected =
        json!({ "installationId": INSTALLATION, "resourceId": first["id"], "projectId": "prj_1" });
    cloud
        .webhook("integration-resource.project-disconnected", disconnected)
        .await?;
    assert_eq!(connection_of(&cloud, "prj_1").await?, Value::Null);

    // Status Pages switched off: a monitor, on no page.
    let mut pages_off = settings();
    pages_off.push(("SERVER_PRODUCTS", "monitors"));
    let without_pages = Cloud::with_records(&pool, &pages_off).await?;
    let second = with_page("Two", "key-2").await?;
    let project = cloud.purchase(&second).await?["projectId"].clone();
    connect(
        &without_pages,
        &second,
        "prj_2",
        "two",
        Some("two.acme.test"),
    )
    .await?;
    let monitors = monitors_in(&cloud, &project).await?;
    assert_eq!(monitors.len(), 1);
    let on_pages = cloud
        .row(
            "StatusPageResource",
            &format!(
                r#""projectId" = '{}'"#,
                project.as_str().unwrap_or_default()
            ),
        )
        .await?;
    assert_eq!(on_pages, Value::Null);

    // The page takes no more monitors: a monitor, on no page.
    refuse(&cloud, "INSERT", "StatusPageResource").await?;
    let third = with_page("Three", "key-3").await?;
    let project = cloud.purchase(&third).await?["projectId"].clone();
    connect(&cloud, &third, "prj_3", "three", Some("three.acme.test")).await?;
    assert_eq!(monitors_in(&cloud, &project).await?.len(), 1);

    // A project without the statuses a monitor's criteria need.
    let fourth = cloud.add("Four", "key-4").await?;
    let project = cloud.purchase(&fourth).await?["projectId"].clone();
    sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "projectId" = $1::uuid"#)
        .bind(project.as_str())
        .execute(&pool)
        .await?;
    connect(&cloud, &fourth, "prj_4", "four", Some("four.acme.test")).await?;
    assert!(monitors_in(&cloud, &project).await?.is_empty());
    assert!(connection_of(&cloud, "prj_4").await?.is_object());

    // An ended resource: nothing is remembered.
    let fifth = cloud.add("Five", "key-5").await?;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled' WHERE "externalSubscriptionId" = $1"#)
        .bind(fifth["id"].as_str())
        .execute(&pool)
        .await?;
    connect(&cloud, &fifth, "prj_5", "five", Some("five.acme.test")).await?;
    assert_eq!(connection_of(&cloud, "prj_5").await?, Value::Null);

    // A server without its records makes nothing, and acknowledges the webhook.
    let bare = Cloud::new(&pool).await?;
    let sixth = cloud.add("Six", "key-6").await?;
    assert_eq!(
        connect(&bare, &sixth, "prj_6", "six", Some("six.acme.test")).await?,
        StatusCode::OK
    );
    assert_eq!(connection_of(&cloud, "prj_6").await?, Value::Null);
    // Nor does a webhook that does not say which resource it is about.
    let unnamed = json!({ "installationId": INSTALLATION, "project": { "id": "prj_7" } });
    assert_eq!(
        cloud
            .webhook("integration-resource.project-connected", unnamed)
            .await?,
        StatusCode::OK
    );
    assert_eq!(connection_of(&cloud, "prj_7").await?, Value::Null);
    Ok(())
}

// ============================================================================
// Sign-in from Vercel ("Open in OneUptime", `GET /identity/vercel/sso`)
// ============================================================================

/// Whose permissions were built again.
#[derive(Debug, Default)]
struct Rebuilt(parking_lot::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl PermissionRefresher for Rebuilt {
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        self.0.lock().push(user_id.to_string());
        Ok(())
    }

    async fn refresh_permissions_in_project(
        &self,
        _user_id: &str,
        _project_id: &str,
    ) -> Result<(), DbError> {
        Ok(())
    }

    async fn forget_permissions_in_projects(&self, _members: &[(&str, &str)]) {}
}

/// The identity routes' state over `pool`, emailing through `mailbox`, on OneUptime Cloud.
fn identity_on(
    pool: &PgPool,
    mailbox: &Arc<InMemoryAccountMailer>,
) -> Fallible<Arc<ou_auth::router::IdentityAppState>> {
    let config = ou_auth::AuthConfig {
        is_billing_enabled: true,
        ..ou_auth::AuthConfig::new("oneuptime.com", ou_auth::HttpProtocol::Https, SECRET)
    };
    let store = ou_auth::pg_store::PgIdentityStore::new(pool.clone(), &config);
    let state = ou_auth::router::IdentityAppState::new(
        config,
        Arc::new(store),
        Arc::new(ou_auth::passkeys::InMemoryChallengeStore::new()),
        Arc::new(ou_auth::oidc::SsrfGuardedOidcHttpFetcher::from_env(
            &EnvSource::new(),
        )),
    )?
    .with_mailer(Arc::clone(mailbox) as Arc<dyn AccountMailer>);
    Ok(Arc::new(state))
}

/// The claims of the ID token Vercel exchanges Ada's sign-in code for.
fn adas_id_token() -> Value {
    with(adas(), "type", json!("id_token"))
}

/// What Opening in OneUptime from Vercel answers, with Vercel exchanging the code for the token
/// of `claims` (none: Vercel answers `exchange` itself).
struct Opened {
    status: StatusCode,
    location: Option<String>,
    cookies: Vec<String>,
    page: String,
}

impl Cloud {
    /// The person Vercel sent opens `query` (`/identity/vercel/sso?...`) on `sign_in` from
    /// 203.0.113.7, with Vercel exchanging the code for a token of `claims`.
    async fn open(
        &self,
        sign_in: &Router,
        query: &str,
        claims: Option<&Value>,
    ) -> Fallible<Opened> {
        if let Some(claims) = claims {
            self.vercel.answer_json(
                200,
                json!({ "id_token": self.signer.sign(claims)?, "token_type": "Bearer" }),
            );
        }
        let response = sign_in
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/vercel/sso?{query}"))
                    .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh)")
                    .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 50_000))))
                    .body(Body::empty())?,
            )
            .await?;
        let status = response.status();
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let cookies = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(|cookie| cookie.split('=').next().unwrap_or_default().to_string())
            .collect();
        let page =
            String::from_utf8_lossy(&response.into_body().collect().await?.to_bytes()).into_owned();
        Ok(Opened {
            status,
            location,
            cookies,
            page,
        })
    }

    /// Who is a member of `project`, in which team, and whether they accepted.
    async fn members_of(&self, project: &Value) -> Fallible<Vec<(String, String, bool)>> {
        let project = Uuid::parse_str(project.as_str().ok_or("a project")?)?;
        Ok(sqlx::query_as(
            r#"SELECT u.email, t.name, COALESCE(tm."hasAcceptedInvitation", false)
               FROM "TeamMember" tm JOIN "User" u ON u._id = tm."userId"
               JOIN "Team" t ON t._id = tm."teamId"
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL
               ORDER BY u.email, t.name"#,
        )
        .bind(project)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// Opening a resource from Vercel signs the person in to its project: the code is exchanged for
/// Vercel's ID token, the account is made (its address verified, as Vercel vouches for it), the
/// person joins the project's team their Vercel role gives - an admin its Admin team, anyone
/// else its Members - and lands where the link was for, signed in with a session from Vercel.
#[tokio::test]
async fn opening_a_resource_from_vercel_signs_the_person_in_to_its_project() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let resource = cloud.add("Production", "key-sign-in").await?;
    let resource_id = resource["id"].as_str().ok_or("a resource ID")?.to_string();
    let project = cloud.purchase(&resource).await?["projectId"].clone();
    let mailbox = Arc::new(InMemoryAccountMailer::new());
    let identity = identity_on(&pool, &mailbox)?;
    let rebuilt = Arc::new(Rebuilt::default());
    assert!(identity
        .permissions
        .relay_to(Arc::clone(&rebuilt) as Arc<dyn PermissionRefresher>));
    let sign_in = build_vercel_sign_in_router(Arc::clone(&cloud.provider), Some(identity));
    cloud.asked();

    // Grace, a viewer on the team, opens the resource: a new account, a member of its project.
    let grace = with(
        with(
            with(adas_id_token(), "user_email", json!("Grace@Acme.test")),
            "user_role",
            json!("USER"),
        ),
        "user_name",
        json!("Grace Hopper"),
    );
    let opened = cloud
        .open(
            &sign_in,
            &format!("mode=sso&code=one-time-code&state=st-1&resource_id={resource_id}"),
            Some(&grace),
        )
        .await?;
    assert_eq!(opened.status, StatusCode::FOUND, "{}", opened.page);
    let project_id = project.as_str().ok_or("a project")?;
    assert_eq!(
        opened.location.as_deref(),
        Some(format!("/dashboard/{project_id}/home/").as_str())
    );
    assert!(
        opened.cookies.iter().any(|name| name == "user-token"),
        "{:?}",
        opened.cookies
    );
    let exchange = cloud.asked();
    assert_eq!(exchange.len(), 1);
    let sent = exchange.first().ok_or("the exchange")?;
    assert_eq!(
        (sent.method.as_str(), sent.uri.as_str()),
        ("POST", "/v1/integrations/sso/token")
    );
    assert_eq!(
        sent.json(),
        json!({
            "grant_type": "authorization_code",
            "code": "one-time-code",
            "state": "st-1",
            "client_id": "oac_oneuptime",
            "client_secret": CLIENT_SECRET,
        })
    );
    let account = cloud.row("User", "email = 'grace@acme.test'").await?;
    assert_eq!(
        (&account["isEmailVerified"], &account["name"]),
        (&json!(true), &json!("Grace Hopper"))
    );
    assert_eq!(account["isPasswordGenerated"], json!(true));
    let session = cloud
        .row(
            "UserSession",
            &format!(
                r#""userId" = '{}'"#,
                account["_id"].as_str().unwrap_or_default()
            ),
        )
        .await?;
    assert_eq!(session["additionalInfo"]["signInMethod"], json!("Vercel"));
    // The session is of her browser, at the address it connected from.
    assert_eq!(
        (&session["ipAddress"], &session["userAgent"]),
        (&json!("203.0.113.7"), &json!("Mozilla/5.0 (Macintosh)"))
    );
    // Her permissions are built again, now she is in the project.
    let graces_id = account["_id"].as_str().unwrap_or_default().to_string();
    assert_eq!(rebuilt.0.lock().clone(), vec![graces_id.clone()]);
    assert!(cloud.members_of(&project).await?.contains(&(
        "grace@acme.test".to_string(),
        "Members".to_string(),
        true
    )));

    // Lin, an admin, opens the team's resources for billing: the Admin team, the billing page.
    let lin = with(adas_id_token(), "user_email", json!("lin@acme.test"));
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c-2&path=billing", Some(&lin))
        .await?;
    assert_eq!(
        opened.location.as_deref(),
        Some(format!("/dashboard/{project_id}/settings/billing").as_str())
    );
    assert!(cloud.members_of(&project).await?.contains(&(
        "lin@acme.test".to_string(),
        "Admin".to_string(),
        true
    )));
    // Ada, who added the resource, keeps the team she is in: its owners.
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c-ada", Some(&adas_id_token()))
        .await?;
    assert_eq!(opened.status, StatusCode::FOUND, "{}", opened.page);
    let adas_teams: Vec<String> = cloud
        .members_of(&project)
        .await?
        .into_iter()
        .filter(|(member, _, _)| member == "ada@acme.test")
        .map(|(_, team, _)| team)
        .collect();
    assert_eq!(adas_teams, vec!["Owners".to_string()]);
    // Lin joined a team, Ada nothing: only Lin's permissions were built again.
    assert_eq!(rebuilt.0.lock().len(), 2);
    // The support link lands on OneUptime's support, an invitation not accepted yet is.
    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false WHERE "userId" = (SELECT _id FROM "User" WHERE email = 'grace@acme.test')"#)
        .execute(&pool)
        .await?;
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c-3&support=true", Some(&grace))
        .await?;
    assert_eq!(
        opened.location.as_deref(),
        Some("https://oneuptime.com/support")
    );
    assert!(cloud.members_of(&project).await?.contains(&(
        "grace@acme.test".to_string(),
        "Members".to_string(),
        true
    )));
    for (path, lands) in [
        ("usage", "settings/billing"),
        ("secrets", "settings/telemetry-ingestion-keys"),
        ("support", "support"),
    ] {
        let opened = cloud
            .open(
                &sign_in,
                &format!("mode=sso&code=c&path={path}&invoice_id="),
                Some(&grace),
            )
            .await?;
        assert!(
            opened
                .location
                .as_deref()
                .is_some_and(|at| at.ends_with(lands)),
            "{path}"
        );
    }
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c&invoice_id=inv_1", Some(&grace))
        .await?;
    assert!(opened
        .location
        .as_deref()
        .is_some_and(|at| at.ends_with("settings/billing")));
    Ok(())
}

/// An account with two-factor authentication, and a master admin's, join the project all the
/// same and are sent to sign in with their password; one whose own address waited to be confirmed
/// is signed in, and the password nobody ever signed in with goes. A blocked one, an address
/// Vercel has not verified or OneUptime cannot use, and a server where sign-up is off, sign nobody
/// in; nor does a team or resource OneUptime does not have.
#[tokio::test]
async fn opening_from_vercel_signs_in_only_whom_every_sign_in_would() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let resource = cloud.add("Production", "key-rules").await?;
    let project = cloud.purchase(&resource).await?["projectId"].clone();
    let mailbox = Arc::new(InMemoryAccountMailer::new());
    let identity = identity_on(&pool, &mailbox)?;
    let sign_in =
        build_vercel_sign_in_router(Arc::clone(&cloud.provider), Some(Arc::clone(&identity)));
    let person = |email: &str| with(adas_id_token(), "user_email", json!(email));
    let says = |opened: &Opened, words: &str| {
        assert_eq!(opened.status, StatusCode::OK, "{}", opened.page);
        assert!(opened.cookies.is_empty(), "{:?}", opened.cookies);
        assert!(opened.page.contains(words), "{}", opened.page);
    };
    for (email, sql) in [
        (
            "two-factor@acme.test",
            r#"UPDATE "User" SET "enableTwoFactorAuth" = true WHERE email = 'two-factor@acme.test'"#,
        ),
        (
            "admin@acme.test",
            r#"UPDATE "User" SET "isMasterAdmin" = true WHERE email = 'admin@acme.test'"#,
        ),
    ] {
        sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug, "isEmailVerified") VALUES ($1, 1, $2, $3, true)"#)
            .bind(Uuid::new_v4())
            .bind(email)
            .bind(format!("user-{}", Uuid::new_v4()))
            .execute(&pool)
            .await?;
        sqlx::query(sql).execute(&pool).await?;
        let opened = cloud
            .open(&sign_in, "mode=sso&code=c", Some(&person(email)))
            .await?;
        says(&opened, "Please sign in with your password.");
        assert!(cloud
            .members_of(&project)
            .await?
            .iter()
            .any(|(member, team, _)| member == email && team == "Admin"));
    }
    for (email, is_blocked) in [("blocked@acme.test", true), ("waiting@acme.test", false)] {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, email, slug, "isEmailVerified", "isBlocked", password)
               VALUES ($1, 1, $2, $3, false, $4, 'chosen-before')"#,
        )
        .bind(Uuid::new_v4())
        .bind(email)
        .bind(format!("user-{}", Uuid::new_v4()))
        .bind(is_blocked)
        .execute(&pool)
        .await?;
    }
    let blocked = person("blocked@acme.test");
    says(
        &cloud
            .open(&sign_in, "mode=sso&code=c", Some(&blocked))
            .await?,
        "Account blocked.",
    );
    let waiting = person("waiting@acme.test");
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c", Some(&waiting))
        .await?;
    assert_eq!(opened.status, StatusCode::FOUND, "{}", opened.page);
    assert!(
        opened.cookies.iter().any(|name| name == "user-token"),
        "{:?}",
        opened.cookies
    );
    let account = cloud.row("User", "email = 'waiting@acme.test'").await?;
    assert_eq!(account["isEmailVerified"], json!(true));
    assert_eq!(account["isPasswordGenerated"], json!(true));
    assert_ne!(account["password"], json!("chosen-before"));
    identity.after_answer.wait().await;
    let sent: Vec<(String, String)> = mailbox
        .sent()
        .into_iter()
        .map(|mail| (mail.to, mail.subject))
        .collect();
    assert_eq!(
        sent,
        vec![(
            "waiting@acme.test".to_string(),
            "Your OneUptime password was removed".to_string()
        )]
    );
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c",
                Some(&with(adas_id_token(), "user_email_verified", json!(false))),
            )
            .await?,
        "Verify your email address on Vercel.",
    );
    says(
        &cloud
            .open(&sign_in, "mode=sso&code=c", Some(&person("not an address")))
            .await?,
        "is not one OneUptime can use",
    );
    // No new account at a domain the server refuses for one, as with every other sign-in.
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "blockedEmailDomains" = 'junk-mail.test'"#)
        .await?;
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c",
                Some(&person("someone@junk-mail.test")),
            )
            .await?,
        "Use a different email address.",
    );
    assert_eq!(
        cloud
            .row("User", "email = 'someone@junk-mail.test'")
            .await?,
        Value::Null
    );
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "disableSignup" = true"#)
        .await?;
    says(
        &cloud
            .open(&sign_in, "mode=sso&code=c", Some(&person("new@acme.test")))
            .await?,
        "Sign up is disabled.",
    );
    assert_eq!(
        cloud.row("User", "email = 'new@acme.test'").await?,
        Value::Null
    );
    // Resources the person cannot open, and a team OneUptime is not installed on.
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c&resource_id=res_gone",
                Some(&adas_id_token()),
            )
            .await?,
        "This OneUptime resource was deleted, or is not finished being set up.",
    );
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c",
                Some(&with(adas_id_token(), "installation_id", Value::Null)),
            )
            .await?,
        "Vercel did not say which installation you came from.",
    );
    cloud
        .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
        .await?;
    says(
        &cloud
            .open(&sign_in, "mode=sso&code=c", Some(&adas_id_token()))
            .await?,
        "This Vercel team has no OneUptime resource yet.",
    );
    cloud
        .change(r#"UPDATE "VercelMarketplaceInstallation" SET status = 'Deleted'"#)
        .await?;
    says(
        &cloud
            .open(&sign_in, "mode=sso&code=c", Some(&adas_id_token()))
            .await?,
        "OneUptime is not installed on this Vercel team.",
    );
    Ok(())
}

/// What signs nobody in, before Vercel is asked or after: no code, a server that requires SSO,
/// a server that does not sell through Vercel or runs no identity routes, a code Vercel does
/// not take, a token Vercel did not sign for this integration or that is no ID token, one that
/// names nobody, Vercel's keys out of reach, and a person the project cannot take.
#[tokio::test]
async fn what_vercel_does_not_vouch_for_signs_nobody_in() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::with_records(&pool, &settings()).await?;
    cloud.install().await?;
    let resource = cloud.add("Production", "key-refusals").await?;
    let mailbox = Arc::new(InMemoryAccountMailer::new());
    let identity = identity_on(&pool, &mailbox)?;
    let sign_in =
        build_vercel_sign_in_router(Arc::clone(&cloud.provider), Some(Arc::clone(&identity)));
    let says = |opened: &Opened, words: &str| {
        assert_eq!(opened.status, StatusCode::OK, "{}", opened.page);
        assert!(opened.cookies.is_empty());
        assert!(opened.page.contains(words), "{}", opened.page);
    };
    cloud.asked();
    says(
        &cloud.open(&sign_in, "mode=sso&state=s", None).await?,
        "Open OneUptime from Vercel.",
    );
    // The server's sign-in rule cannot be read: nobody is signed in, and Vercel is not asked.
    let unreadable = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://nobody:nothing@127.0.0.1:1/none")?;
    let rule_unread = build_vercel_sign_in_router(
        Arc::clone(&cloud.provider),
        Some(identity_on(&unreadable, &mailbox)?),
    );
    says(
        &cloud.open(&rule_unread, "mode=sso&code=c", None).await?,
        "Please open OneUptime from your Vercel dashboard again in a minute.",
    );
    assert!(cloud.asked().is_empty(), "no code is spent");
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .await?;
    assert!(identity.is_sso_required().await?);
    says(
        &cloud.open(&sign_in, "mode=sso&code=c", None).await?,
        "Sign in with SSO instead.",
    );
    assert!(cloud.asked().is_empty(), "no code is spent");
    cloud
        .change(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = false"#)
        .await?;
    // Vercel refuses the code, or answers without a token.
    cloud
        .vercel
        .answer_json(400, json!({ "error": { "code": "invalid_grant" } }));
    says(
        &cloud.open(&sign_in, "mode=sso&code=used", None).await?,
        "We could not reach Vercel to sign you in.",
    );
    cloud
        .vercel
        .answer_json(200, json!({ "token_type": "Bearer" }));
    says(
        &cloud.open(&sign_in, "mode=sso&code=c", None).await?,
        "We could not reach Vercel to sign you in.",
    );
    for claims in [
        with(adas_id_token(), "aud", json!("oac_someone_else")),
        adas(),
        with(adas_id_token(), "user_role", Value::Null),
    ] {
        says(
            &cloud
                .open(&sign_in, "mode=sso&code=c", Some(&claims))
                .await?,
            "Vercel&#39;s sign-in could not be checked.",
        );
    }
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c",
                Some(&with(vercels_own(), "type", json!("id_token"))),
            )
            .await?,
        "Vercel did not say who you are.",
    );
    // The project cannot take another person.
    cloud
        .change(r#"ALTER TABLE "TeamMember" ADD CONSTRAINT "no_more_people" CHECK ("createdAt" < '2000-01-01') NOT VALID"#)
        .await?;
    says(
        &cloud
            .open(
                &sign_in,
                "mode=sso&code=c",
                Some(&with(
                    adas_id_token(),
                    "user_email",
                    json!("late@acme.test"),
                )),
            )
            .await?,
        "You could not be added to the OneUptime project of this resource",
    );
    cloud
        .change(r#"ALTER TABLE "TeamMember" DROP CONSTRAINT "no_more_people""#)
        .await?;
    // A project without the team the role joins: the person is in no project, and still lands.
    let project = cloud.purchase(&resource).await?["projectId"].clone();
    sqlx::query(
        r#"UPDATE "Team" SET name = 'Viewers' WHERE "projectId" = $1::uuid AND name = 'Members'"#,
    )
    .bind(project.as_str().unwrap_or_default())
    .execute(&pool)
    .await?;
    let viewer = with(
        with(adas_id_token(), "user_email", json!("viewer@acme.test")),
        "user_role",
        json!("USER"),
    );
    let opened = cloud
        .open(&sign_in, "mode=sso&code=c", Some(&viewer))
        .await?;
    assert_eq!(opened.status, StatusCode::FOUND, "{}", opened.page);
    assert!(!cloud
        .members_of(&project)
        .await?
        .iter()
        .any(|(member, _, _)| member == "viewer@acme.test"));

    // No identity routes on this server; no records to add people with; no Vercel integration;
    // Vercel's keys out of reach.
    let no_identity = build_vercel_sign_in_router(Arc::clone(&cloud.provider), None);
    says(
        &cloud.open(&no_identity, "mode=sso&code=c", None).await?,
        "We could not sign you in from Vercel.",
    );
    let bare = Cloud::new(&pool).await?;
    let without_records =
        build_vercel_sign_in_router(Arc::clone(&bare.provider), Some(Arc::clone(&identity)));
    says(
        &bare
            .open(&without_records, "mode=sso&code=c", Some(&adas_id_token()))
            .await?,
        "Something went wrong. Please open OneUptime from your Vercel dashboard again.",
    );
    let mut off = settings();
    off.retain(|(name, _)| *name != "VERCEL_MARKETPLACE_CLIENT_ID");
    let not_selling = Cloud::with(&pool, &off).await?;
    let not_selling_router = build_vercel_sign_in_router(
        Arc::clone(&not_selling.provider),
        Some(Arc::clone(&identity)),
    );
    says(
        &not_selling
            .open(&not_selling_router, "mode=sso&code=c", None)
            .await?,
        "This OneUptime server does not sell through Vercel Marketplace.",
    );
    let unreachable = VercelProvider::from_env(
        pool.clone(),
        &EnvSource::from_pairs(settings()),
        Arc::new(Semaphore::in_process()),
        Arc::new(LocalCacheBackend::new(4)),
    )
    .with_vercel_at("http://127.0.0.1:1/jwks", &cloud.vercel.serve().await?);
    let unreachable_router = build_vercel_sign_in_router(Arc::new(unreachable), Some(identity));
    says(
        &cloud
            .open(
                &unreachable_router,
                "mode=sso&code=c",
                Some(&adas_id_token()),
            )
            .await?,
        "We could not reach Vercel to sign you in.",
    );
    Ok(())
}

#[tokio::test]
async fn vercel_rotate_secrets_clips_overlong_resource_description() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let resource = cloud.add("Shop", "").await?;
    let resource_id = resource["id"].as_str().ok_or("an ID")?;

    let long_name = "v".repeat(400);
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET details = jsonb_set(details, '{name}', to_jsonb($1::text))
           WHERE "externalSubscriptionId" = $2"#,
    )
    .bind(&long_name)
    .bind(resource_id)
    .execute(&pool)
    .await?;

    let rotate = format!("installations/{INSTALLATION}/resources/{resource_id}/secrets/rotate");
    let (status, rotated) = cloud
        .call(
            &vercels_own(),
            Method::POST,
            &rotate,
            json!({ "delayOldSecretsExpirationHours": 0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{rotated}");

    let descriptions: Vec<String> = sqlx::query_scalar(
        r#"SELECT description FROM "TelemetryIngestionKey" WHERE description IS NOT NULL"#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        descriptions.iter().any(|d| d.chars().count() == 500),
        "expected clipped 500-char description in {descriptions:?}"
    );
    Ok(())
}

#[tokio::test]
async fn vercel_provision_replaces_soft_deleted_ingestion_key() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    cloud.install().await?;
    let first = cloud.add("Shop", "soft-deleted-key-replay").await?;
    let resource_id = first["id"].as_str().ok_or("an ID")?;
    let first_secret = key_of(&first)?;
    assert!(!first_secret.is_empty());

    let old_key_id: String = sqlx::query_scalar(
        r#"SELECT details ->> 'telemetryIngestionKeyId'
           FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = $1"#,
    )
    .bind(resource_id)
    .fetch_one(&pool)
    .await?;

    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "deletedAt" = NOW() WHERE _id::text = $1"#)
        .bind(&old_key_id)
        .execute(&pool)
        .await?;

    let replayed = cloud.add("Shop", "soft-deleted-key-replay").await?;
    assert_eq!(replayed["id"], first["id"]);
    let next_secret = key_of(&replayed)?;
    assert!(!next_secret.is_empty(), "must not emit an empty secret");
    assert_ne!(
        next_secret, first_secret,
        "must not hand back the soft-deleted ingestion key"
    );

    let new_key_id: String = sqlx::query_scalar(
        r#"SELECT details ->> 'telemetryIngestionKeyId'
           FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = $1"#,
    )
    .bind(resource_id)
    .fetch_one(&pool)
    .await?;
    assert_ne!(new_key_id, old_key_id);

    // If the resource has no project to mint a replacement key for and its key is soft-deleted,
    // secrets() must refuse rather than handing out an empty secret.
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "deletedAt" = NOW() WHERE _id::text = $1"#)
        .bind(&new_key_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET "projectId" = NULL
           WHERE "externalSubscriptionId" = $1"#,
    )
    .bind(resource_id)
    .execute(&pool)
    .await?;
    let path = format!("installations/{INSTALLATION}/resources");
    let body = json!({
        "name": "Shop",
        "productId": "iap_oneuptime",
        "billingPlanId": "growth",
        "metadata": { "createStatusPage": false },
        "key": "soft-deleted-key-replay",
    });
    let (status, answer) = cloud.call(&adas(), Method::POST, &path, body).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    Ok(())
}
