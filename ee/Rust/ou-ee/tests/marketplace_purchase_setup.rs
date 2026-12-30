//! Setting up a OneUptime Cloud purchase from a marketplace (#14755), as the buyer's browser
//! does it, on a live PostgreSQL, with stand-ins for Microsoft Entra and Marketplace, AWS
//! Marketplace, and Google's token endpoint and Procurement API: the purchase is
//! recorded with what the marketplace says of it (`AzureMarketplaceInbound.resolveLandingToken`,
//! `MarketplacePurchases.recordPurchase`), the purchase page shows it with the buyer's projects
//! and the plans (`MarketplacePurchaseClaim.getDetails`), and completing it activates it on its
//! marketplace before anything is linked, links it with what the marketplace answered and
//! moves the project's billing over, with a job that ends its card subscriptions
//! (`MarketplacePurchaseClaim.complete`, `MarketplacePurchases.linkToProject`,
//! `ProjectService.moveBillingToMarketplace`).

#[path = "support/access_checks.rs"]
mod access_checks;
#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/logged.rs"]
mod logged;
#[path = "support/new_project.rs"]
mod new_project;
#[path = "support/put_off_check.rs"]
mod put_off_check;

use access_checks::AccessChecks;
use async_trait::async_trait;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_marketplace::FakeMarketplace;
use google_service_account::service_account_key;
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use logged::Logged;
use new_project::{unlike_one_made_in_the_dashboard, Hearers};
use ou_auth::member_set_up::SET_UP_JOB;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_ee::cloud_marketplace_adapters::{
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    GoogleCloudMarketplaceAdapter, MarketplacePurchaseFacts, PurchaseStatus,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureSaasApi};
use ou_ee::marketplace::{
    build_pg_cloud_marketplace_api_router, CloudMarketplaceKind, MarketplacePurchaseResolver,
    MarketplaceTokenRefusal, NewProjects, PgCloudMarketplaceState, PgMarketplaceStore,
    ResolvedMarketplacePurchase, MARKETPLACE_CLAIM_COOKIE, MARKETPLACE_PURCHASE_PENDING_COOKIE,
};
use ou_ee::marketplace_api::{
    marketplace_http_client, GoogleCloudEndpoints, GoogleCloudMarketplaceApi,
    GoogleServiceAccountKey, MARKETPLACE_HTTP_TIMEOUT,
};
use ou_ee::pg_billing::END_SUBSCRIPTIONS_JOB;
use ou_ee::plan_change_notices::{OperatorSlack, SubscriptionNotices};
use ou_jobs::PgJobQueue;
use ou_notifications::slack::SlackClient;
use ou_testkit::TestPgDatabase;
use put_off_check::{PutOffChecks, SERVED_AGAIN};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const GOOGLE_SERVICE: &str = "oneuptime-cloud.endpoints.oneuptime-marketplace.cloud.goog";

/// The stand-ins a world's marketplaces answer from.
#[derive(Default)]
struct Fakes {
    azure: FakeMarketplace,
    entra: FakeMarketplace,
    aws: FakeMarketplace,
    google: FakeMarketplace,
    /// The channel where the people who run the server read of subscriptions.
    slack: FakeMarketplace,
    /// Who hears of a new project.
    hearers: Hearers,
}

/// A server selling through Microsoft, AWS and Google Cloud, and the buyer: signed in, the
/// owner of "Acme Production", which is paid by card.
struct World {
    pool: PgPool,
    store: PgMarketplaceStore,
    app: Router,
    ids: Identities,
    fakes: Fakes,
    cache: Arc<dyn CacheBackend>,
    access: AccessChecks,
    /// The server's records, with every table's hooks.
    records: Arc<PgService>,
    buyer_id: Uuid,
    buyer: Header,
    project_id: Uuid,
}

async fn spawn() -> TestResult<Option<(TestPgDatabase, World)>> {
    spawn_with(|_| {}).await
}

async fn spawn_with(
    customize: impl FnOnce(&mut PgCloudMarketplaceState),
) -> TestResult<Option<(TestPgDatabase, World)>> {
    // What the setup logs is written, as a server writes it.
    ou_testkit::trace_everything();
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let ids = Identities::new();
    let fakes = Fakes::default();
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let (access, plans) = AccessChecks::over(&pool);
    let store = PgMarketplaceStore::new(pool.clone()).telling(SubscriptionNotices {
        cache: Some(Arc::clone(&cache)),
        operator_slack: Some(OperatorSlack {
            webhook: fakes.slack.serve().await?,
            client: SlackClient::new("https://slack.test/api", false),
        }),
        plans,
    });
    let buyer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, name)
           VALUES ($1, 1, 'buyer@acme.test', 'acme-buyer', 'Ada Buyer')"#,
    )
    .bind(buyer_id)
    .execute(&pool)
    .await?;
    let buyer = ids.session_of(&buyer_id.to_string(), false)?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId", "planName",
               "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
           VALUES ($1, 1, 'Acme Production', 'acme-production', 'plan_growth', 'Growth',
                   'sub_flat', 'sub_metered', 'active', 'active')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    member_of(&pool, &ids, project_id, buyer_id, &["ProjectOwner"]).await?;

    let azure_origin = fakes.azure.serve().await?;
    let entra_origin = fakes.entra.serve().await?;
    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant-of-the-offer"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "fulfillment-app"),
        ("AZURE_MARKETPLACE_CLIENT_SECRET", "app-secret"),
        (
            "AZURE_MARKETPLACE_TOKEN_URL",
            &format!("{entra_origin}/token"),
        ),
        ("AZURE_MARKETPLACE_API_BASE_URL", &azure_origin),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,plan_free,plan_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,plan_growth,plan_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,plan_enterprise,plan_enterprise_y,-1,-1,3,14",
        ),
    ]);
    let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
    let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let key = service_account_key(
        &key,
        "marketplace@oneuptime-marketplace.iam.gserviceaccount.com",
    )?;
    let google_origin = fakes.google.serve().await?;
    let google = GoogleCloudMarketplaceApi::new(
        http.clone(),
        "oneuptime-marketplace",
        GoogleServiceAccountKey::parse(&key).ok_or("a key")?,
        Some(GOOGLE_SERVICE.to_string()),
    )
    .with_endpoints(GoogleCloudEndpoints {
        token_url: format!("{google_origin}/token"),
        procurement_base_url: format!("{google_origin}/procurement/v1"),
        service_control_base_url: format!("{google_origin}/control/v1"),
    });
    let mut state = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state.adapters = Arc::new(CloudMarketplaceAdapters {
        aws: Some(AwsMarketplaceAdapter::new(
            AwsSellerApi::new(http.clone(), "AKIAOUSELLER", "seller-secret")
                .with_origin(fakes.aws.serve().await?),
        )),
        azure: Some(AzureMarketplaceAdapter::new(
            AzureSaasApi::new(http, "tenant-of-the-offer", "fulfillment-app", "app-secret")
                .with_origins(&azure_origin, &entra_origin),
        )),
        google_cloud: Some(GoogleCloudMarketplaceAdapter::new(
            google,
            GOOGLE_SERVICE,
            format!("{GOOGLE_SERVICE}/usage_units"),
        )),
        vercel: None,
    });
    state.new_projects = fakes.hearers.told_by(&env, &pool, &access.0).await?;
    let records = Arc::clone(&state.new_projects.records);
    customize(&mut state);
    let app = build_pg_cloud_marketplace_api_router(Arc::new(state), ids.auth());
    Ok(Some((
        db,
        World {
            pool,
            store,
            app,
            ids,
            fakes,
            cache,
            access,
            records,
            buyer_id,
            buyer,
            project_id,
        },
    )))
}

/// Makes `user` a member of `project`, holding `permissions` there.
async fn member_of(
    pool: &PgPool,
    ids: &Identities,
    project: Uuid,
    user: Uuid,
    permissions: &[&str],
) -> TestResult {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team_id)
    .bind(project)
    .bind(format!("owners-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "teamId", "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(team_id)
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    let known = ids.known_project(&project.to_string());
    ids.grant(&user.to_string(), known, permissions)?;
    Ok(())
}

impl World {
    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[Header],
        body: Option<Value>,
    ) -> TestResult<(StatusCode, HeaderMap, Value)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        let request = builder.body(match body {
            Some(body) => Body::from(body.to_string()),
            None => Body::empty(),
        })?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// The claim cookie of a purchase recorded as `purchase` says, as an arrival records it.
    async fn claim(
        &self,
        marketplace: CloudMarketplaceKind,
        purchase: ResolvedMarketplacePurchase,
    ) -> TestResult<Header> {
        let token = self.store.record_claim(marketplace, &purchase).await?;
        Ok(cookie(&token))
    }

    /// The claim cookie of a purchase on AWS, whose agreement `agreement` is active.
    async fn bought_on_aws(&self, agreement: &str) -> TestResult<Header> {
        let active = json!({ "agreementId": agreement, "status": "ACTIVE" });
        self.fakes.aws.answer_json(200, active);
        let purchase = ResolvedMarketplacePurchase {
            facts: MarketplacePurchaseFacts {
                external_entitlement_id: Some(agreement.to_string()),
                ..MarketplacePurchaseFacts::default()
            },
            ..ResolvedMarketplacePurchase::new(format!("license-of-{agreement}"))
        };
        self.claim(CloudMarketplaceKind::Aws, purchase).await
    }

    /// Has the purchase `id` on `marketplace` pay for the buyer's project, since forty days ago.
    async fn paid_by(&self, marketplace: CloudMarketplaceKind, id: &str) -> TestResult {
        self.claim(marketplace, ResolvedMarketplacePurchase::new(id))
            .await?;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "projectId" = $3, "linkedAt" = NOW() - INTERVAL '40 days'
               WHERE "marketplace" = $1 AND "externalSubscriptionId" = $2"#,
        )
        .bind(marketplace.as_db_str())
        .bind(id)
        .bind(self.project_id)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Project" SET "billingMarketplace" = $2,
                   "paymentProviderSubscriptionId" = NULL,
                   "paymentProviderMeteredSubscriptionId" = NULL WHERE _id = $1"#,
        )
        .bind(self.project_id)
        .bind(marketplace.as_db_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Has `marketplace` say, `days_ago`, that the purchase `id` of the buyer's project is `status`.
    async fn is_now(
        &self,
        marketplace: CloudMarketplaceKind,
        id: &str,
        status: PurchaseStatus,
        days_ago: i32,
    ) -> TestResult {
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "status" = $3, "updatedAt" = NOW() - $4 * INTERVAL '1 day'
               WHERE "marketplace" = $1 AND "externalSubscriptionId" = $2"#,
        )
        .bind(marketplace.as_db_str())
        .bind(id)
        .bind(status.as_str())
        .bind(days_ago)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = $2,
                   "paymentProviderMeteredSubscriptionStatus" = $2 WHERE _id = $1"#,
        )
        .bind(self.project_id)
        .bind(status.project_subscription_status())
        .execute(&self.pool)
        .await?;
        let project = self.project_id.to_string();
        self.access.0.forget_current_plan(&project).await;
        Ok(())
    }

    async fn complete(&self, cookie: Header, choice: Value) -> TestResult<(StatusCode, Value)> {
        let (status, _, body) = self
            .send(
                "POST",
                "/marketplace/purchase/complete",
                &[self.buyer, cookie],
                Some(choice),
            )
            .await?;
        Ok((status, body))
    }

    async fn details(&self, cookie: Header) -> TestResult<(StatusCode, Value)> {
        let (status, _, body) = self
            .send(
                "POST",
                "/marketplace/purchase/details",
                &[self.buyer, cookie],
                None,
            )
            .await?;
        Ok((status, body))
    }

    /// Asks as the buyer while something that `uri` reads cannot be read: the answer says that the
    /// server ran into a problem, with the `reference` it was asked under, and what failed, `why`,
    /// is in the log under it and nowhere else.
    async fn fails(
        &self,
        (logged, why): (&Logged, &str),
        reference: &'static str,
        headers: &[Header],
        (method, uri, body): (&str, &str, Option<Value>),
    ) -> TestResult {
        let headers = [headers, &[self.buyer, ("x-request-id", reference)]].concat();
        let (status, _, answer) = self.send(method, uri, &headers, body).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {why}");
        assert_eq!(
            answer,
            json!({
                "error": format!("The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {reference}."),
                "reference": reference,
            }),
            "{uri}: {why}"
        );
        let lines = logged.with(reference);
        assert!(
            matches!(lines.as_slice(), [line] if line.contains(why)),
            "{uri}: {why}: {lines:?}"
        );
        Ok(())
    }

    /// The purchase recorded as `external_id` on `marketplace`.
    async fn purchase(&self, marketplace: &str, external_id: &str) -> TestResult<Purchase> {
        let row = sqlx::query(
            r#"SELECT "_id", "status", "projectId", "linkedByUserId", "externalCustomerId",
                      "externalEntitlementId", "externalOfferId", "externalPlanId", "quantity",
                      "usageReportingId", "purchaserEmail", "isFreeTrial", "externalState",
                      "isUsageMetered", "usageReportedUntil",
                      COALESCE("unreportedUsageInUSD", 0)::float8 AS "unreported",
                      "claimTokenHash" IS NOT NULL AS "hasClaim",
                      "lastSyncedAt" IS NOT NULL AS "wasSynced"
               FROM "MarketplaceSubscription"
               WHERE "marketplace" = $1 AND "externalSubscriptionId" = $2"#,
        )
        .bind(marketplace)
        .bind(external_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Purchase {
            id: row.try_get("_id")?,
            status: row.try_get("status")?,
            project_id: row.try_get("projectId")?,
            linked_by: row.try_get("linkedByUserId")?,
            customer: row.try_get("externalCustomerId")?,
            entitlement: row.try_get("externalEntitlementId")?,
            offer: row.try_get("externalOfferId")?,
            plan: row.try_get("externalPlanId")?,
            quantity: row.try_get("quantity")?,
            usage_reporting_id: row.try_get("usageReportingId")?,
            purchaser_email: row.try_get("purchaserEmail")?,
            is_free_trial: row.try_get("isFreeTrial")?,
            external_state: row.try_get("externalState")?,
            is_usage_metered: row.try_get("isUsageMetered")?,
            usage_reported_until: row.try_get("usageReportedUntil")?,
            unreported: row.try_get("unreported")?,
            has_claim: row.try_get("hasClaim")?,
            was_synced: row.try_get("wasSynced")?,
        })
    }

    /// How a project is billed: marketplace, card subscriptions and their statuses.
    async fn billing_of(&self, project: Uuid) -> TestResult<Billing> {
        Ok(sqlx::query_as(
            r#"SELECT "billingMarketplace", "paymentProviderSubscriptionId",
                      "paymentProviderMeteredSubscriptionId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus"
               FROM "Project" WHERE _id = $1"#,
        )
        .bind(project)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the queued jobs that end card subscriptions are told.
    async fn subscriptions_to_end(&self) -> TestResult<Vec<Value>> {
        let jobs = r#"SELECT "payload"->'data' FROM "ou_jobs"
                      WHERE "payload"->>'jobName' = $1 ORDER BY "id""#;
        let jobs = sqlx::query_scalar(jobs).bind(END_SUBSCRIPTIONS_JOB);
        Ok(jobs.fetch_all(&self.pool).await?)
    }

    /// The jobs that wait to give the buyer what a member of `project` starts with.
    async fn waiting_set_ups(&self, project: &str) -> TestResult<i64> {
        let jobs = r#"SELECT COUNT(*) FROM "ou_jobs"
                      WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'projectId' = $2
                        AND "payload"->'data'->>'userId' = $3"#;
        let jobs = sqlx::query_scalar(jobs).bind(SET_UP_JOB).bind(project);
        let jobs = jobs.bind(self.buyer_id.to_string());
        Ok(jobs.fetch_one(&self.pool).await?)
    }
}

/// A purchase row, as these tests read it.
#[derive(Debug)]
struct Purchase {
    id: Uuid,
    status: String,
    project_id: Option<Uuid>,
    linked_by: Option<Uuid>,
    customer: Option<String>,
    entitlement: Option<String>,
    offer: Option<String>,
    plan: Option<String>,
    quantity: Option<i32>,
    usage_reporting_id: Option<String>,
    purchaser_email: Option<String>,
    is_free_trial: bool,
    external_state: Option<String>,
    is_usage_metered: bool,
    usage_reported_until: Option<DateTime<Utc>>,
    unreported: f64,
    has_claim: bool,
    was_synced: bool,
}

type Billing = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A project the purchase page made: its name, marketplace, plan ID, plan name and trial end.
type MadeProject = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

fn cookie(token: &str) -> Header {
    (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={token}").into_boxed_str()),
    )
}

fn cookie_of(headers: &HeaderMap) -> Option<Header> {
    let raw = headers.get(header::SET_COOKIE)?.to_str().ok()?;
    let (name, value) = raw.split(';').next()?.split_once('=')?;
    (name == MARKETPLACE_CLAIM_COOKIE).then(|| cookie(value))
}

/// The refusal of a project that another purchase pays for.
fn already_billed() -> (StatusCode, Value) {
    let words = "This project is already billed through a cloud marketplace purchase.";
    (StatusCode::BAD_REQUEST, json!({ "error": words }))
}

fn near_now(moment: Option<DateTime<Utc>>) -> bool {
    moment.is_some_and(|moment| (Utc::now() - moment).num_seconds().abs() < 60)
}

/// What Microsoft's `resolve` answers for the buyer's token.
fn resolved(status: &str) -> Value {
    json!({
        "id": "az-sub-1",
        "subscriptionName": "Contoso's OneUptime",
        "offerId": "oneuptime-cloud",
        "planId": "pay-as-you-go",
        "quantity": 3,
        "subscription": {
            "id": "az-sub-1",
            "name": "Contoso's OneUptime",
            "saasSubscriptionStatus": status,
            "beneficiary": { "emailId": "it@contoso.test", "tenantId": "tenant-contoso" },
            "purchaser": { "emailId": "buyer@contoso.test", "tenantId": "tenant-buyer" },
            "isFreeTrial": false,
            "term": { "startDate": "2026-12-01", "termUnit": "P1M" },
        },
    })
}

/// The Microsoft buyer arrives on the landing page signed in, is sent to the purchase page
/// with the purchase recorded as Microsoft has it, sees it there with their projects and the
/// plans, and links it to their project: Microsoft activates it - billing starts - and the
/// project moves over from card billing, its card subscriptions ended with a final invoice.
/// Coming back with it set up answers the same project, asking Microsoft nothing.
#[tokio::test]
async fn a_microsoft_purchase_is_recorded_activated_and_moves_its_project_over() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let fakes = &world.fakes;
    fakes
        .entra
        .answer_json(200, json!({ "access_token": "landing-token" }));
    fakes
        .azure
        .answer_json(200, resolved("PendingFulfillmentStart"));
    let (status, headers, _) = world
        .send(
            "GET",
            "/marketplace/azure/landing?token=marketplace-token",
            &[world.buyer],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/accounts/marketplace")
    );
    let claim = cookie_of(&headers).ok_or("the claim cookie")?;
    let resolve = fakes.azure.last().ok_or("the resolve")?;
    assert!(
        resolve.uri.starts_with("/saas/subscriptions/resolve"),
        "{}",
        resolve.uri
    );
    assert_eq!(
        resolve.header("x-ms-marketplace-token"),
        "marketplace-token"
    );

    // Recorded as Microsoft has it, and not active: nobody has linked it to a project yet.
    let recorded = world.purchase("Azure", "az-sub-1").await?;
    assert_eq!(
        (
            recorded.status.as_str(),
            recorded.customer.as_deref(),
            recorded.offer.as_deref(),
            recorded.plan.as_deref(),
            recorded.quantity,
            recorded.purchaser_email.as_deref(),
            recorded.external_state.as_deref(),
        ),
        (
            "Pending",
            Some("tenant-contoso"),
            Some("oneuptime-cloud"),
            Some("pay-as-you-go"),
            Some(3),
            Some("buyer@contoso.test"),
            Some("PendingFulfillmentStart"),
        )
    );
    assert!(recorded.is_usage_metered && !recorded.is_free_trial && recorded.was_synced);
    assert!(recorded.has_claim && recorded.project_id.is_none());

    // The purchase page: what Microsoft said of it, the buyer's projects, and the plans with
    // a list price a new project can start on.
    let (status, details) = world.details(claim).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        details,
        json!({
            "marketplace": "Azure",
            "marketplaceName": "Microsoft Marketplace",
            "status": "Pending",
            "buyerId": "tenant-contoso",
            "buyerEmail": "buyer@contoso.test",
            "marketplacePlan": "pay-as-you-go",
            "isFreeTrial": false,
            "linkedProjectId": null,
            "signedInEmail": "buyer@acme.test",
            "projects": [{ "id": world.project_id.to_string(), "name": "Acme Production", "isEligible": true }],
            "plans": [
                { "planId": "plan_free", "name": "Free", "monthlyPricePerUserInUSD": 0, "isCustomPricing": false },
                { "planId": "plan_growth", "name": "Growth", "monthlyPricePerUserInUSD": 22, "isCustomPricing": false },
            ],
            "canCreateProject": true,
        })
    );

    // Linked: Microsoft is asked for the subscription, which waits for its buyer, and
    // activates it with its plan and seats; then the project moves over.
    fakes
        .entra
        .answer_json(200, json!({ "access_token": "fulfillment-token" }));
    let mut waiting = resolved("PendingFulfillmentStart")["subscription"].clone();
    waiting["planId"] = json!("pay-as-you-go");
    waiting["offerId"] = json!("oneuptime-cloud");
    waiting["quantity"] = json!(3);
    fakes.azure.answer_json(200, waiting);
    fakes.azure.answer_json(200, json!({}));
    let (status, headers, linked) = world
        .send(
            "POST",
            "/marketplace/purchase/complete",
            &[world.buyer, claim],
            Some(json!({ "projectId": world.project_id.to_string() })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{linked}");
    assert_eq!(
        linked,
        json!({
            "projectId": world.project_id.to_string(),
            "redirectUrl": format!("/dashboard/{}/settings/billing", world.project_id),
        })
    );
    assert!(headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|set| set.contains("Expires=Thu, 01 Jan 1970")));
    let asked: Vec<(String, String)> = fakes
        .azure
        .seen()
        .iter()
        .skip(1)
        .map(|seen| {
            (
                seen.method.clone(),
                seen.uri.split('?').next().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        asked,
        vec![
            (
                "GET".to_string(),
                "/api/saas/subscriptions/az-sub-1".to_string()
            ),
            (
                "POST".to_string(),
                "/api/saas/subscriptions/az-sub-1/activate".to_string()
            ),
        ]
    );
    let activation = fakes.azure.last().ok_or("the activation")?;
    assert_eq!(
        activation.header("authorization"),
        "Bearer fulfillment-token"
    );
    assert_eq!(
        activation.json(),
        json!({ "planId": "pay-as-you-go", "quantity": 3 })
    );

    let linked = world.purchase("Azure", "az-sub-1").await?;
    assert_eq!(linked.status, "Active");
    assert_eq!(linked.project_id, Some(world.project_id));
    assert_eq!(linked.linked_by, Some(world.buyer_id));
    assert_eq!(linked.external_state.as_deref(), Some("Subscribed"));
    assert!(near_now(linked.usage_reported_until), "{linked:?}");
    assert!(linked.unreported == 0.0 && !linked.has_claim);
    assert_eq!(
        world.billing_of(world.project_id).await?,
        (
            Some("Azure".to_string()),
            None,
            None,
            Some("active".to_string()),
            Some("active".to_string())
        )
    );
    // A job that came with the move ends both card subscriptions, each on a final invoice.
    let to_end = json!({
        "projectId": world.project_id,
        "subscriptionIds": ["sub_flat", "sub_metered"],
        "endedBy": "marketplace",
    });
    assert_eq!(world.subscriptions_to_end().await?, [to_end]);

    // Back from Microsoft's "manage" link: the purchase on record follows what Microsoft says,
    // and the buyer goes straight to the billing page of the project it pays for.
    fakes
        .entra
        .answer_json(200, json!({ "access_token": "landing-token" }));
    fakes.azure.answer_json(200, resolved("Subscribed"));
    let (status, headers, _) = world
        .send(
            "GET",
            "/marketplace/azure/landing?token=again",
            &[world.buyer],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some(format!("/dashboard/{}/settings/billing", world.project_id).as_str())
    );
    assert!(cookie_of(&headers).is_none());
    assert_eq!(world.purchase("Azure", "az-sub-1").await?.status, "Active");
    // A claim of it that is still around: the page shows it set up, and setting it up again
    // answers the project it pays for, asking Microsoft nothing more.
    let again = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-sub-1"),
        )
        .await?;
    let (status, details) = world.details(again).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(details["status"], json!("Active"));
    assert_eq!(
        details["linkedProjectId"],
        json!(world.project_id.to_string())
    );
    // Its own project is the purchase's, not one billed by another purchase.
    assert_eq!(details["projects"][0]["isEligible"], json!(true));
    let calls = fakes.azure.seen().len();
    let (status, answer) = world.complete(again, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["projectId"], json!(world.project_id.to_string()));
    assert_eq!(fakes.azure.seen().len(), calls);
    Ok(())
}

/// A Google Cloud buyer names a new project: the order is approved - which is what activates
/// it - and the project is made for the buyer on the plan they picked, with its trial, billed
/// by Google from the start, linked with the order and its usage reporting ID.
#[tokio::test]
async fn a_google_purchase_is_approved_and_pays_for_a_new_project() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let google = &world.fakes.google;
    let claim = world
        .claim(
            CloudMarketplaceKind::GoogleCloud,
            ResolvedMarketplacePurchase::new("E-1234-ABCD"),
        )
        .await?;
    google.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    google.answer_json(
        200,
        json!({ "approvals": [{ "name": "signup", "state": "APPROVED" }] }),
    );
    google.answer_json(
        200,
        json!({ "entitlements": [{
            "name": "providers/oneuptime-marketplace/entitlements/ent-1",
            "account": "providers/oneuptime-marketplace/accounts/E-1234-ABCD",
            "state": "ENTITLEMENT_ACTIVATION_REQUESTED",
            "plan": "pay-as-you-go",
            "productExternalName": GOOGLE_SERVICE,
            "usageReportingId": "project_number:998877665544",
        }] }),
    );
    google.answer_json(200, json!({}));
    let (status, answer) = world
        .complete(
            claim,
            json!({ "projectName": "  Contoso Monitoring  ", "planId": "plan_growth_y" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let project_id = Uuid::parse_str(answer["projectId"].as_str().ok_or("a project")?)?;
    assert_ne!(project_id, world.project_id);
    let approved = google.last().ok_or("the approval")?;
    assert_eq!(
        approved.uri,
        "/procurement/v1/providers/oneuptime-marketplace/entitlements/ent-1:approve"
    );

    let made: MadeProject = sqlx::query_as(
        r#"SELECT name, "billingMarketplace", "paymentProviderPlanId", "planName", "trialEndsAt"
               FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        (
            made.0.as_str(),
            made.1.as_deref(),
            made.2.as_deref(),
            made.3.as_deref()
        ),
        (
            "Contoso Monitoring",
            Some("GoogleCloud"),
            Some("plan_growth"),
            Some("Growth")
        )
    );
    assert!(made
        .4
        .is_some_and(|ends| (ends - (Utc::now() + ChronoDuration::days(14)))
            .num_minutes()
            .abs()
            < 5));
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation""#,
    )
    .bind(project_id)
    .bind(world.buyer_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(owners, 1);
    let linked = world.purchase("GoogleCloud", "E-1234-ABCD").await?;
    assert_eq!(
        (
            linked.status.as_str(),
            linked.project_id,
            linked.customer.as_deref(),
            linked.entitlement.as_deref(),
            linked.plan.as_deref(),
            linked.usage_reporting_id.as_deref(),
            linked.external_state.as_deref(),
        ),
        (
            "Active",
            Some(project_id),
            Some("E-1234-ABCD"),
            Some("ent-1"),
            Some("pay-as-you-go"),
            Some("project_number:998877665544"),
            Some("ENTITLEMENT_ACTIVE"),
        )
    );
    // A new project has no card to end; the buyer's own project is left as it was.
    assert!(world.subscriptions_to_end().await?.is_empty());
    assert_eq!(world.billing_of(world.project_id).await?.0, None);
    Ok(())
}

/// The project a buyer names for a purchase is the one they would have got in the Dashboard,
/// billed by the marketplace: with every setting and record it starts with, who made it, the
/// campaign they came from and the retention the server's admin chose. They are let into it at
/// once, and the people who run the server and the product's analytics hear of it, once (#17643).
#[tokio::test]
async fn a_project_bought_starts_as_one_made_in_the_dashboard() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    for sql in [
        r#"UPDATE "User" SET "companyName" = 'Acme', "companyPhoneNumber" = '+15550100',
               "utmSource" = 'newsletter', "utmCampaign" = 'winter',
               "clickIds" = '{"gclid": "g-1"}'::jsonb"#,
        r#"INSERT INTO "GlobalConfig" (_id, version, "defaultIncidentRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 90)
           ON CONFLICT (_id) DO UPDATE SET "defaultIncidentRetentionInDays" = 90"#,
    ] {
        sqlx::query(sql).execute(&world.pool).await?;
    }
    // The access checks remember which projects the buyer is in.
    let buyer = world.buyer_id.to_string();
    let known = world.access.0.get_user_global_permissions(&buyer).await?;
    assert_eq!(known.project_ids, [world.project_id.to_string()]);

    let claim = world.bought_on_aws("agmt-shop").await?;
    let choice = json!({ "projectName": "Acme Shop", "planId": "plan_growth" });
    let (status, answer) = world.complete(claim, choice).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let bought = answer["projectId"].as_str().ok_or("a project")?;
    let known = world.access.0.get_user_global_permissions(&buyer).await?;
    assert!(known.project_ids.iter().any(|project| project == bought));

    let project = bought.parse()?;
    let of_the_purchase = ["MarketplaceSubscription"];
    let (records, pool) = (&world.records, &world.pool);
    let unlike = unlike_one_made_in_the_dashboard(records, pool, project, &of_the_purchase);
    assert_eq!(unlike.await?, Vec::<String>::new());
    // They can be paged in it, and the job that would have seen to that is off the queue.
    assert_eq!(world.waiting_set_ups(bought).await?, 0);
    let kept: (i32, Option<String>) = sqlx::query_as(
        r#"SELECT "incidentRetentionInDays", "utmCampaign" FROM "Project" WHERE _id = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    assert_eq!(kept, (90, Some("winter".to_string())));

    let hearers = &world.fakes.hearers;
    let made = format!(
        "*Project Created:*\n*Project Name:* Acme Shop\n*Project ID:* {bought}\n*Created By:* Ada Buyer (buyer@acme.test)\n*Plan:* Growth\n*Subscription Status:* active"
    );
    assert_eq!(hearers.slack.slack_texts(1).await, [made]);
    let events = hearers.analytics.arrived(1).await;
    assert_eq!(events.len(), 1);
    let event = events[0].json();
    assert_eq!(event["event"], json!("server/project_created"));
    assert_eq!(event["distinct_id"], json!("buyer@acme.test"));
    let about = &event["properties"];
    assert_eq!(
        [&about["project_id"], &about["plan"], &about["utm_source"]],
        [&json!(bought), &json!("Growth"), &json!("newsletter")]
    );
    Ok(())
}

/// The purchase pays for its project from the moment it is linked. What the server then does for
/// every new project can fail: the log says so, and the buyer has the project, with what nothing
/// in it works without (#17643).
#[tokio::test]
async fn a_project_bought_stands_when_what_follows_its_purchase_fails() -> TestResult {
    let nowhere = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
    nowhere.close().await;
    let failing = NewProjects::on(nowhere).records;
    let Some((_db, world)) = spawn_with(|state| state.new_projects.records = failing).await? else {
        return Ok(());
    };
    let claim = world.bought_on_aws("agmt-shop").await?;
    let (logged, _guard) = Logged::start();
    let choice = json!({ "projectName": "Acme Shop", "planId": "plan_growth" });
    let (status, answer) = world.complete(claim, choice).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let bought = answer["projectId"].as_str().ok_or("a project")?;
    for failed in ["its default records were not made", "nobody was told of it"] {
        let line = format!("Project {bought} was bought on a marketplace, and {failed}: ");
        assert_eq!(logged.with(&line).len(), 1, "{:?}", logged.with(""));
    }
    // The owner is set up to be paged by the job that was saved with their membership (#18856).
    let line = "What the maker of a new project starts with could not be written; a job does it.";
    assert_eq!(logged.with(line).len(), 1, "{:?}", logged.with(""));
    assert_eq!(world.waiting_set_ups(bought).await?, 1);
    assert!(world.fakes.hearers.slack.seen().is_empty());
    let has: (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT COUNT(*) FROM "MonitorStatus" WHERE "projectId" = $1),
                  (SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2)"#,
    )
    .bind(Uuid::parse_str(bought)?)
    .bind(world.buyer_id)
    .fetch_one(&world.pool)
    .await?;
    assert!(has.0 > 0 && has.1 > 0, "{has:?}");
    Ok(())
}

/// The buyer's choice is checked before the marketplace is asked anything, and a refusal the
/// marketplace gives is shown in its own words: nothing is linked or activated, and no
/// project is made or moved.
#[tokio::test]
async fn a_purchase_is_refused_before_anything_is_activated_or_linked() -> TestResult {
    let Some((_db, world)) = spawn_with(|state| {
        let adapters =
            Arc::get_mut(&mut state.adapters).map(|adapters| adapters.google_cloud.take());
        assert!(adapters.is_some());
    })
    .await?
    else {
        return Ok(());
    };
    let aws_purchase = |agreement: Option<&str>| ResolvedMarketplacePurchase {
        external_subscription_id: format!(
            "arn:aws:license-manager::111122223333:license:{}",
            Uuid::new_v4()
        ),
        facts: MarketplacePurchaseFacts {
            external_customer_id: Some("111122223333".to_string()),
            external_entitlement_id: agreement.map(str::to_string),
            ..MarketplacePurchaseFacts::default()
        },
        status: None,
    };
    let claim = world
        .claim(CloudMarketplaceKind::Aws, aws_purchase(Some("agmt-1")))
        .await?;
    let refused = |words: &str| (StatusCode::BAD_REQUEST, json!({ "error": words }));
    for (choice, words) in [
        (
            json!({}),
            "Choose a project for this purchase, or name a new one.",
        ),
        (
            json!({ "projectId": "not-an-id" }),
            "Choose a project for this purchase, or name a new one.",
        ),
        (
            json!({ "projectName": "   ", "planId": "plan_growth" }),
            "Enter a name for the new project.",
        ),
        (
            json!({ "projectName": "x".repeat(101), "planId": "plan_growth" }),
            "A project name can be at most 100 characters.",
        ),
        (
            json!({ "projectName": "Acme", "planId": "plan_unknown" }),
            "Choose a plan for the new project.",
        ),
        (
            json!({ "projectName": "Acme", "planId": "plan_enterprise" }),
            "Choose a plan for the new project.",
        ),
        (
            json!({ "projectName": "Acme" }),
            "Choose a plan for the new project.",
        ),
    ] {
        assert_eq!(
            world.complete(claim, choice.clone()).await?,
            refused(words),
            "{choice}"
        );
    }
    // A name another project of theirs has, as the Dashboard refuses it (#17643).
    let taken = json!({ "projectName": " ACME production ", "planId": "plan_growth" });
    let refusal = json!({
        "error": "You already have a project with the same name. Choose another name.",
        "refusalCode": "name_taken",
        "takenById": world.project_id.to_string(),
    });
    assert_eq!(
        world.complete(claim, taken).await?,
        (StatusCode::BAD_REQUEST, refusal)
    );
    // Only master admins make projects on a server that restricts it.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "disableUserProjectCreation") VALUES ($1, 1, true)
           ON CONFLICT (_id) DO UPDATE SET "disableUserProjectCreation" = true"#,
    )
    .bind(Uuid::nil())
    .execute(&world.pool)
    .await?;
    let (status, details) = world.details(claim).await?;
    assert_eq!(
        (status, &details["canCreateProject"]),
        (StatusCode::OK, &json!(false))
    );
    assert_eq!(
        world
            .complete(
                claim,
                json!({ "projectName": "Acme", "planId": "plan_growth" })
            )
            .await?,
        (
            StatusCode::FORBIDDEN,
            json!({ "error": "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin." })
        )
    );
    assert!(world.fakes.aws.seen().is_empty());

    // The marketplace refuses, in words the buyer can act on, or cannot be reached.
    let project = json!({ "projectId": world.project_id.to_string() });
    world
        .fakes
        .aws
        .answer_json(200, json!({ "agreementId": "agmt-1", "status": "EXPIRED" }));
    assert_eq!(
        world.complete(claim, project.clone()).await?,
        refused("This AWS Marketplace subscription is no longer active. Subscribe to OneUptime on AWS Marketplace again to continue.")
    );
    world
        .fakes
        .aws
        .answer_json(500, json!({ "__type": "InternalServiceErrorException" }));
    assert_eq!(
        world.complete(claim, project.clone()).await?,
        refused("We could not reach AWS Marketplace to set up your purchase. Please try again in a minute.")
    );
    let unagreed = world
        .claim(CloudMarketplaceKind::Aws, aws_purchase(None))
        .await?;
    assert_eq!(
        world.complete(unagreed, project.clone()).await?,
        refused("AWS is still setting up your subscription. Wait a minute, then reload this page.")
    );
    // A marketplace this server does not sell through.
    let google = world
        .claim(
            CloudMarketplaceKind::GoogleCloud,
            ResolvedMarketplacePurchase::new("E-OTHER"),
        )
        .await?;
    assert_eq!(
        world.complete(google, project.clone()).await?,
        refused("Google Cloud Marketplace is not available on this server.")
    );
    let linked: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MarketplaceSubscription" WHERE "projectId" IS NOT NULL OR status = 'Active'"#,
    )
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(linked, 0);
    let projects: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Project""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(projects, 1);
    assert_eq!(
        world.billing_of(world.project_id).await?,
        (
            None,
            Some("sub_flat".to_string()),
            Some("sub_metered".to_string()),
            Some("active".to_string()),
            Some("active".to_string())
        )
    );
    assert!(world.subscriptions_to_end().await?.is_empty());

    // A purchase set up for a project the buyer is not in.
    let theirs = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Theirs', 'theirs')"#,
    )
    .bind(theirs)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET "projectId" = $1, status = 'Active'
           WHERE "externalSubscriptionId" = 'E-OTHER'"#,
    )
    .bind(theirs)
    .execute(&world.pool)
    .await?;
    assert_eq!(
        world.complete(google, project).await?,
        refused("This purchase is already set up for a project you are not a member of. Ask one of its Project Owners to invite you.")
    );
    Ok(())
}

/// An AWS purchase whose agreement is active moves the buyer's project over: the marketplace
/// bills it from now. The people who run the server read of the move, with the project's plan and
/// status (#17389). Nobody had paid for the project any more: from here on its requests are
/// answered, and the check its probe put off is due (#17594, #17597).
#[tokio::test]
async fn an_aws_purchase_moves_its_project_over_and_it_is_served_again() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Aws,
            ResolvedMarketplacePurchase {
                external_subscription_id: "arn:aws:license-manager::111122223333:license:l-1"
                    .to_string(),
                facts: MarketplacePurchaseFacts {
                    external_customer_id: Some("111122223333".to_string()),
                    external_entitlement_id: Some("agmt-1".to_string()),
                    ..MarketplacePurchaseFacts::default()
                },
                status: None,
            },
        )
        .await?;
    world.fakes.aws.answer_json(
        200,
        json!({ "agreementId": "agmt-1", "status": "ACTIVE", "proposalSummary": { "offerId": "offer-1" } }),
    );
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid',
               "paymentProviderMeteredSubscriptionStatus" = 'unpaid' WHERE _id = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    let checks = PutOffChecks::of(&world.pool, world.project_id).await?;
    assert!(world.access.are_unpaid(world.project_id).await?);
    let (status, answer) = world
        .complete(claim, json!({ "projectId": world.project_id.to_string() }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!world.access.are_unpaid(world.project_id).await?);
    let due_and_told = checks.due_and_told(&world.pool, world.cache.as_ref());
    assert_eq!(due_and_told.await?, SERVED_AGAIN);
    let linked = world
        .purchase("AWS", "arn:aws:license-manager::111122223333:license:l-1")
        .await?;
    assert_eq!(
        (
            linked.status.as_str(),
            linked.offer.as_deref(),
            linked.external_state.as_deref()
        ),
        ("Active", Some("offer-1"), Some("ACTIVE"))
    );
    assert_eq!(
        world.billing_of(world.project_id).await?,
        (
            Some("AWS".to_string()),
            None,
            None,
            Some("active".to_string()),
            Some("active".to_string())
        )
    );
    let told = format!(
        "*Project Plan Changed:*\n*Project Name:* Acme Production\n*Project ID:* {}\n*Plan:* Growth\n*Subscription Status:* active",
        world.project_id
    );
    assert_eq!(world.fakes.slack.slack_texts(1).await, [told]);
    Ok(())
}

/// Whoever stopped a purchase and buys again, on the same marketplace or on another one, sets the
/// new purchase up for the project they have: it is served again at once, and billed from then on,
/// by the new purchase alone. The one that ended lets go of the project, and what that one had not
/// billed is charged to nobody. What its marketplace still says of it changes nothing (#18285).
#[tokio::test]
async fn a_new_purchase_pays_for_a_project_whose_purchase_has_ended() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let project_id = world.project_id;
    let (azure, aws) = (CloudMarketplaceKind::Azure, CloudMarketplaceKind::Aws);
    let ended = PurchaseStatus::Cancelled;
    world.paid_by(azure, "az-sub-1").await?;
    world.is_now(azure, "az-sub-1", ended, 3).await?;
    // Telemetry is billed from the first whole day after a moment that is kept: today where the
    // purchase had ended before, and tomorrow where it was in force today.
    for (old, agreement, days_before) in [
        ((azure, "az-sub-1"), "agmt-1", 1),
        ((aws, "license-of-agmt-1"), "agmt-2", 0),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" (_id, version, "projectId", "primaryEntityId",
                   day, "productType", "dataIngestedInGB", "isReportedToBillingProvider",
                   "totalCostInUSD")
               VALUES ($1, 1, $2, $1, 'Dec 14, 2026', 'Logs', 1.5, false, 0.5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&world.pool)
        .await?;
        assert!(world.access.are_unpaid(project_id).await?);
        let claim = world.bought_on_aws(agreement).await?;
        let (_, details) = world.details(claim).await?;
        let offered = json!([{
            "id": project_id.to_string(),
            "name": "Acme Production",
            "isEligible": true,
        }]);
        assert_eq!(details["projects"], offered);

        let choice = json!({ "projectId": project_id.to_string() });
        let (status, answer) = world.complete(claim, choice).await?;

        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(!world.access.are_unpaid(project_id).await?);
        let linked = world
            .purchase("AWS", &format!("license-of-{agreement}"))
            .await?;
        assert_eq!(linked.project_id, Some(project_id));
        assert!(near_now(linked.usage_reported_until));
        let left = world.purchase(old.0.as_db_str(), old.1).await?;
        assert_eq!((left.status.as_str(), left.project_id), ("Cancelled", None));
        let (starts_at, unbilled): (Option<DateTime<Utc>>, f64) = sqlx::query_as(
            r#"SELECT p."meteredBillingStartsAt", SUM(u."totalCostInUSD")::float8
               FROM "Project" p JOIN "TelemetryUsageBilling" u ON u."projectId" = p._id
               GROUP BY p._id"#,
        )
        .fetch_one(&world.pool)
        .await?;
        let starts_at = starts_at.map(|at| at + ChronoDuration::days(days_before));
        assert!(near_now(starts_at), "{agreement}: {starts_at:?}");
        assert_eq!(unbilled, 0.0);
        // Then this one is stopped too.
        if agreement == "agmt-1" {
            world.is_now(aws, "license-of-agmt-1", ended, 0).await?;
        }
    }
    assert!(world.subscriptions_to_end().await?.is_empty());

    let billing = world.billing_of(project_id).await?;
    let active = Some("active".to_string());
    assert_eq!(
        billing,
        (Some("AWS".to_string()), None, None, active.clone(), active)
    );
    for status in ["Unsubscribed", "Suspended", "Subscribed"] {
        let token = json!({ "access_token": "landing-token" });
        world.fakes.entra.answer_json(200, token);
        world.fakes.azure.answer_json(200, resolved(status));
        let landing = "/marketplace/azure/landing?token=t";
        let (arrived, ..) = world.send("GET", landing, &[world.buyer], None).await?;
        assert_eq!(arrived, StatusCode::SEE_OTHER);
        assert_eq!(world.billing_of(project_id).await?, billing, "{status}");
    }
    Ok(())
}

/// A purchase pays for its project until it has ended, also while its marketplace has it suspended,
/// as for a payment that is late. No other one takes the project over, and the marketplace of the
/// other is not asked to start it (#18285).
#[tokio::test]
async fn a_project_whose_purchase_has_not_ended_takes_no_other() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let azure = CloudMarketplaceKind::Azure;
    world.paid_by(azure, "az-sub-1").await?;
    let claim = world.bought_on_aws("agmt-1").await?;
    let project = world.project_id.to_string();
    for status in [PurchaseStatus::Active, PurchaseStatus::Suspended] {
        world.is_now(azure, "az-sub-1", status, 0).await?;
        let billing = world.billing_of(world.project_id).await?;
        let (_, details) = world.details(claim).await?;
        let listed = json!([{
            "id": project,
            "name": "Acme Production",
            "isEligible": false,
            "refusal": "already_billed_by_marketplace",
        }]);
        assert_eq!(details["projects"], listed);
        let completed = world.complete(claim, json!({ "projectId": project }));
        assert_eq!(completed.await?, already_billed());
        assert_eq!(world.billing_of(world.project_id).await?, billing);
        let paying = world.purchase("Azure", "az-sub-1").await?;
        assert_eq!(paying.project_id, Some(world.project_id));
    }
    assert!(world.fakes.aws.seen().is_empty());
    Ok(())
}

/// Two purchases are set up for the same project at the same moment, as by two of its owners. One
/// pays for it. The marketplace of the other is asked nothing, so nothing is billed there, and that
/// purchase can still pay for another project (#18285).
#[tokio::test]
async fn of_two_purchases_set_up_for_a_project_at_once_one_pays_for_it() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let azure = CloudMarketplaceKind::Azure;
    world.paid_by(azure, "az-sub-1").await?;
    world
        .is_now(azure, "az-sub-1", PurchaseStatus::Cancelled, 3)
        .await?;
    let claims = [
        world.bought_on_aws("agmt-1").await?,
        world.bought_on_aws("agmt-2").await?,
    ];
    let choice = json!({ "projectId": world.project_id.to_string() });
    let [first, second] = claims.map(|claim| world.complete(claim, choice.clone()));
    let (first, second) = tokio::try_join!(first, second)?;

    let refused = [first, second].map(|answer| answer == already_billed());
    let left = match refused {
        [true, false] => claims[0],
        [false, true] => claims[1],
        both => return Err(format!("one was to be refused: {both:?}").into()),
    };
    assert_eq!(world.fakes.aws.seen().len(), 1);
    let paying: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "MarketplaceSubscription" WHERE "projectId" = $1"#,
    )
    .bind(world.project_id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(paying, ["Active"]);
    let another = json!({ "projectName": "Acme Shop", "planId": "plan_growth" });
    let (status, answer) = world.complete(left, another).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// A purchase on record takes the status its marketplace reports as Node's `updatePurchase`
/// takes it, and its project's billing follows; one a deleted row still holds the place of is
/// not recorded, and the buyer is told.
#[tokio::test]
async fn a_purchase_on_record_follows_its_marketplace_and_its_project_follows_it() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    // Linked to the buyer's project and billing it.
    let claimed = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-sub-1"),
        )
        .await?;
    let _ = claimed;
    let purchase = world.purchase("Azure", "az-sub-1").await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET status = 'Active', "projectId" = $2 WHERE _id = $1"#,
    )
    .bind(purchase.id)
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'Azure' WHERE _id = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    // Microsoft suspended it: the project is unpaid now.
    world
        .fakes
        .entra
        .answer_json(200, json!({ "access_token": "landing-token" }));
    world.fakes.azure.answer_json(200, resolved("Suspended"));
    let (status, _, _) = world
        .send(
            "GET",
            "/marketplace/azure/landing?token=t",
            &[world.buyer],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let suspended = world.purchase("Azure", "az-sub-1").await?;
    assert_eq!(
        (
            suspended.status.as_str(),
            suspended.external_state.as_deref()
        ),
        ("Suspended", Some("Suspended"))
    );
    let billing = world.billing_of(world.project_id).await?;
    assert_eq!(
        (billing.3.as_deref(), billing.4.as_deref()),
        (Some("unpaid"), Some("unpaid"))
    );

    // A new purchase the marketplace has cancelled already is recorded cancelled, and one it
    // has active is still pending here: nobody has linked it.
    for (id, reported, recorded) in [
        ("az-cancelled", PurchaseStatus::Cancelled, "Cancelled"),
        ("az-suspended", PurchaseStatus::Suspended, "Suspended"),
        ("az-active", PurchaseStatus::Active, "Pending"),
    ] {
        world
            .store
            .record_claim(
                CloudMarketplaceKind::Azure,
                &ResolvedMarketplacePurchase {
                    external_subscription_id: id.to_string(),
                    status: Some(reported),
                    ..ResolvedMarketplacePurchase::default()
                },
            )
            .await?;
        assert_eq!(world.purchase("Azure", id).await?.status, recorded, "{id}");
    }

    // A deleted purchase holds its marketplace ID: the arrival cannot record it.
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription" (_id, version, marketplace, "externalSubscriptionId", status, "deletedAt")
           VALUES ($1, 1, 'Azure', 'az-deleted', 'Cancelled', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .execute(&world.pool)
    .await?;
    assert_eq!(
        world
            .store
            .record_claim(
                CloudMarketplaceKind::Azure,
                &ResolvedMarketplacePurchase::new("az-deleted"),
            )
            .await,
        Err("Marketplace purchase could not be recorded.".to_string())
    );
    Ok(())
}

/// Who completes a purchase is somebody OneUptime still knows.
#[tokio::test]
async fn a_buyer_without_an_account_is_refused() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-gone-buyer"),
        )
        .await?;
    let stranger = world.ids.session_of(&Uuid::new_v4().to_string(), false)?;
    let (status, _, body) = world
        .send(
            "POST",
            "/marketplace/purchase/details",
            &[stranger, claim],
            None,
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "User not found." })
        )
    );
    Ok(())
}

/// A purchase is completed one at a time (`MarketplacePurchaseClaim.complete`'s lock): a
/// completion that waited reads the purchase again once it holds it, and one that went in the
/// meantime is refused as gone, with nothing asked of the marketplace or linked.
#[tokio::test]
async fn a_purchase_that_went_while_its_completion_waited_is_refused() -> TestResult {
    let semaphore = Arc::new(Semaphore::in_process());
    let shared = Arc::clone(&semaphore);
    let Some((_db, world)) = spawn_with(move |state| state.semaphore = shared).await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-went"),
        )
        .await?;
    let purchase = world.purchase("Azure", "az-went").await?;
    // Another completion of it is under way.
    let held = semaphore
        .lock(LockRequest::new(
            "marketplace-purchase-complete",
            purchase.id.to_string(),
        ))
        .await?;
    let choice = json!({ "projectId": world.project_id.to_string() });
    let (completed, (went, released)) = tokio::join!(world.complete(claim, choice), async {
        // Once this completion waits for it, the purchase goes and the other one finishes.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let went = sqlx::query(
            r#"UPDATE "MarketplaceSubscription" SET "deletedAt" = NOW() WHERE _id = $1"#,
        )
        .bind(purchase.id)
        .execute(&world.pool)
        .await;
        (went, semaphore.release(&held).await)
    });
    went?;
    released?;
    assert_eq!(
        completed?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "This purchase was not found." })
        )
    );
    assert!(world.fakes.azure.seen().is_empty());
    let billing = world.billing_of(world.project_id).await?;
    assert_eq!(billing.0, None, "the project is still billed by card");
    Ok(())
}

/// A completion that cannot take the lock of the project, or the purchase's - Valkey is not
/// reached - does nothing: the marketplace is not asked and nothing is linked, and the buyer can
/// try again.
#[tokio::test]
async fn a_completion_that_cannot_be_locked_does_nothing() -> TestResult {
    use fred::interfaces::{ClientLike, KeysInterface};
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    let semaphore = Arc::new(Semaphore::new(client.clone()));
    let shared = Arc::clone(&semaphore);
    let Some((_db, world)) = spawn_with(move |state| state.semaphore = shared).await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-unlocked"),
        )
        .await?;
    let choice = json!({ "projectId": world.project_id.to_string() });
    let purchase = world.purchase("Azure", "az-unlocked").await?;
    // Another change of how the project is billed is under way. The completion has the lock of
    // its purchase and waits for that change, and Valkey goes.
    let change = LockRequest::new("project-billing-change", world.project_id.to_string());
    let _held = semaphore.lock(change).await?;
    let its_lock = format!("mutex:marketplace-purchase-complete-{}", purchase.id);
    let is_locked = async {
        while client.exists::<i64, _>(its_lock.as_str()).await? == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        TestResult::Ok(())
    };
    let (waited, gone) = tokio::join!(world.complete(claim, choice.clone()), async {
        tokio::time::timeout(Duration::from_secs(20), is_locked).await??;
        TestResult::Ok(client.quit().await?)
    });
    gone?;
    for (status, body) in [waited?, world.complete(claim, choice).await?] {
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    }
    assert!(world.fakes.azure.seen().is_empty());
    let purchase = world.purchase("Azure", "az-unlocked").await?;
    assert_eq!(
        (purchase.status.as_str(), purchase.project_id),
        ("Pending", None)
    );
    Ok(())
}

/// Marketplaces that all say a buyer's token is for this purchase.
#[derive(Debug)]
struct Bought(&'static str);

#[async_trait]
impl MarketplacePurchaseResolver for Bought {
    async fn resolve(
        &self,
        _: CloudMarketplaceKind,
        _: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        Ok(ResolvedMarketplacePurchase::new(self.0))
    }
}

/// A buyer who comes while the database does not answer reads what to do next, on the page of
/// their marketplace. On the page where they set the purchase up they read that the server ran
/// into a problem, and a reference to give to those who run it. What failed is in the log, and
/// nowhere else (#17392).
#[tokio::test]
async fn a_buyer_who_comes_while_the_database_is_down_reads_what_to_do_next() -> TestResult {
    let bought = Arc::new(Bought("bought-meanwhile"));
    let Some((_db, world)) = spawn_with(|state| state.purchase_resolver = bought).await? else {
        return Ok(());
    };
    let waiting = ResolvedMarketplacePurchase::new("bought-before");
    let claim = world.claim(CloudMarketplaceKind::Aws, waiting).await?;
    world.pool.close().await;
    let why = "attempted to acquire a connection on a closed pool";
    let (logged, _guard) = Logged::start();

    for (method, uri, form, marketplace, title, next) in [
        (
            "POST",
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=t",
            "AWS Marketplace",
            "We could not set up your AWS Marketplace subscription",
            "Please open the subscription in AWS Marketplace and choose Set up your account again.",
        ),
        (
            "GET",
            "/marketplace/azure/landing?token=t",
            "",
            "Microsoft Marketplace",
            "We couldn't identify this purchase",
            "Reopen this SaaS subscription in the Azure portal or in Microsoft 365 Admin Center and select Configure Account or Manage Account again.",
        ),
        (
            "POST",
            "/marketplace/google-cloud/signup",
            "x-gcp-marketplace-token=t",
            "Google Cloud Marketplace",
            "We could not set up your Google Cloud Marketplace purchase",
            "Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again.",
        ),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form))?;
        let response = world.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        let page = response.into_body().collect().await?.to_bytes();
        let page = String::from_utf8_lossy(&page);
        assert!(page.contains(&format!("<h1>{title}</h1>")), "{page}");
        assert!(page.contains(next), "{page}");
        assert!(!page.contains("pool"), "{page}");
        let line = format!("Could not keep a purchase from {marketplace}: {why}");
        assert_eq!(logged.with(&line).len(), 1, "{:?}", logged.with(""));
    }

    let project = world.ids.known_project(&world.project_id.to_string());
    let choice = json!({ "projectId": project });
    for (reference, method, uri, body) in [
        ("0000000a", "POST", "/marketplace/purchase/details", None),
        (
            "0000000b",
            "POST",
            "/marketplace/purchase/complete",
            Some(choice),
        ),
        ("0000000c", "POST", "/marketplace/purchase/dismiss", None),
        ("0000000d", "GET", "/marketplace/usage", None),
    ] {
        let headers = [claim, tenant(project)];
        let asked = (method, uri, body);
        world
            .fails((&logged, why), reference, &headers, asked)
            .await?;
    }
    Ok(())
}

/// Each thing that is read while a purchase is set up can fail alone, and is answered so too.
/// Nothing was activated or made by then, so the buyer goes on once it can be read again (#17392).
#[tokio::test]
async fn whatever_cannot_be_read_while_a_purchase_is_set_up_is_answered_alike() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let claim = world.bought_on_aws("agmt-later").await?;
    let choice = json!({ "projectName": "Acme Shop", "planId": "plan_growth" });
    let (logged, guard) = Logged::start();
    let details = "/marketplace/purchase/details";
    let complete = "/marketplace/purchase/complete";
    for (reference, table, column, uri, body) in [
        (
            "0000001a",
            "MarketplaceSubscription",
            "usageReportingId",
            details,
            None,
        ),
        ("0000001b", "User", "isMasterAdmin", details, None),
        (
            "0000001c",
            "GlobalConfig",
            "disableUserProjectCreation",
            details,
            None,
        ),
        (
            "0000001d",
            "MarketplaceSubscription",
            "purchaserEmail",
            details,
            None,
        ),
        ("0000001e", "Project", "isBlocked", details, None),
        (
            "0000001f",
            "MarketplaceSubscription",
            "usageReportingId",
            complete,
            Some(&choice),
        ),
        (
            "00000020",
            "TeamMember",
            "hasAcceptedInvitation",
            complete,
            Some(&choice),
        ),
    ] {
        let renamed = |from: &str, to: &str| {
            let change = format!(r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#);
            sqlx::query(AssertSqlSafe(change)).execute(&world.pool)
        };
        renamed(column, "unreadable").await?;
        let asked = ("POST", uri, body.cloned());
        world
            .fails((&logged, column), reference, &[claim], asked)
            .await?;
        renamed("unreadable", column).await?;
    }
    drop(guard);
    assert!(world.fakes.aws.seen().is_empty());
    let (status, answer) = world.complete(claim, choice).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// Whether the purchase that paid for a project before has ended is read last. Where that cannot be
/// read, the buyer is answered alike, and the marketplace is asked nothing.
#[tokio::test]
async fn an_earlier_purchase_that_cannot_be_read_is_answered_alike() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let headers = [world.bought_on_aws("agmt-last").await?];
    let choice = json!({ "projectId": world.project_id.to_string() });
    let (logged, guard) = Logged::start();
    let waits = r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
        WHERE datname = current_database() AND wait_event_type = 'Lock')"#;
    let renamed = |from: &str, to: &str| {
        let table = r#"ALTER TABLE "MarketplaceSubscription""#;
        AssertSqlSafe(format!(r#"{table} RENAME COLUMN "{from}" TO "{to}""#))
    };
    for (reference, uri, body) in [
        ("0000002a", "/marketplace/purchase/details", None),
        ("0000002b", "/marketplace/purchase/complete", Some(&choice)),
    ] {
        // The request has read its own purchase once it waits for the project.
        let mut elsewhere = world.pool.begin().await?;
        sqlx::query(r#"LOCK TABLE "Project""#)
            .execute(&mut *elsewhere)
            .await?;
        let why = r#"column "status" does not exist"#;
        let asked = ("POST", uri, body.cloned());
        let (answered, went) = tokio::join!(
            world.fails((&logged, why), reference, &headers, asked),
            async {
                for _ in 0..1000 {
                    if sqlx::query_scalar(waits).fetch_one(&world.pool).await? {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                sqlx::query(renamed("status", "unreadable"))
                    .execute(&mut *elsewhere)
                    .await?;
                elsewhere.commit().await
            }
        );
        went?;
        answered?;
        sqlx::query(renamed("unreadable", "status"))
            .execute(&world.pool)
            .await?;
    }
    drop(guard);
    assert!(world.fakes.aws.seen().is_empty());
    let [claim] = headers;
    let (status, answer) = world.complete(claim, choice).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// The cookies an answer sets, without the date each also says how long it is kept with; one
/// that is taken away has only that date.
fn cookies_of(headers: &HeaderMap) -> Vec<String> {
    let cookies = headers.get_all(header::SET_COOKIE).iter();
    let without_date = |cookie: &str| {
        let parts = cookie.split("; ");
        let parts = parts.filter(|part| !part.starts_with("Expires=") || part.contains(" 1970 "));
        parts.collect::<Vec<_>>().join("; ")
    };
    cookies
        .filter_map(|cookie| cookie.to_str().ok().map(without_date))
        .collect()
}

/// A purchase waits for its buyer in two cookies, for a day (`MarketplaceClaimToken`, #16860):
/// the claim token, which no script can read, and a marker the Dashboard's JavaScript reads.
/// A buyer who has to sign in first still has both afterwards: signing in takes away the
/// cookies it is sent, which these are not, and the Dashboard finds the marker and brings them
/// back. Setting the purchase up, or dismissing it, takes both away.
#[tokio::test]
async fn a_purchase_waits_for_its_buyer_through_a_sign_in() -> TestResult {
    let spawned = spawn_with(|state| state.microsoft_sign_in_configured = true).await?;
    let Some((_db, world)) = spawned else {
        return Ok(());
    };
    // What `Common/UI/Utils/MarketplacePendingPurchase.ts` looks for.
    assert_eq!(
        MARKETPLACE_PURCHASE_PENDING_COOKIE,
        "oneuptime-marketplace-purchase-pending"
    );
    let token = || json!({ "access_token": "tok" });
    let host: Header = ("host", "oneuptime.test");
    world.fakes.entra.answer_json(200, token());
    let arrived = resolved("PendingFulfillmentStart");
    world.fakes.azure.answer_json(200, arrived.clone());
    let (status, headers, _) = world
        .send("GET", "/marketplace/azure/landing?token=az", &[host], None)
        .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/identity/microsoft/sign-in");
    let claim = cookie_of(&headers).ok_or("a claim")?;
    assert_eq!(
        cookies_of(&headers),
        [
            format!("{}; Max-Age=86400; Path=/api/marketplace; HttpOnly; Secure; SameSite=Lax", claim.1),
            "oneuptime-marketplace-purchase-pending=1; Max-Age=86400; Path=/dashboard; Secure; SameSite=Lax".to_string(),
        ]
    );

    let mut waiting = arrived["subscription"].clone();
    waiting["planId"] = json!("pay-as-you-go");
    waiting["offerId"] = json!("oneuptime-cloud");
    waiting["quantity"] = json!(3);
    world.fakes.entra.answer_json(200, token());
    world.fakes.azure.answer_json(200, waiting);
    world.fakes.azure.answer_json(200, json!({}));
    let choice = json!({ "projectId": world.project_id.to_string() });
    for (uri, body) in [
        ("/marketplace/purchase/complete", Some(choice)),
        ("/marketplace/purchase/dismiss", None),
    ] {
        let sent = [world.buyer, claim, host];
        let (status, headers, body) = world.send("POST", uri, &sent, body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(
            cookies_of(&headers),
            [
                "oneuptime-marketplace-purchase=; Path=/api/marketplace; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Secure; SameSite=Lax",
                "oneuptime-marketplace-purchase-pending=; Path=/dashboard; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Secure; SameSite=Lax",
            ],
            "{uri}"
        );
    }
    Ok(())
}

/// The cookies of a purchase are kept to HTTPS whenever the buyer's browser is on it, and only
/// then (`RequestTransport.isHttps`): a browser drops a `Secure` cookie that comes over plain
/// HTTP, and the buyer would find no purchase waiting.
#[tokio::test]
async fn a_purchases_cookies_are_kept_to_https_where_the_browser_is_on_it() -> TestResult {
    // Nothing is read: no database is asked.
    let store = PgMarketplaceStore::new(PgPool::connect_lazy("postgres://localhost/none")?);
    let ids = Identities::new();
    for (protocol, proxies, host, forwarded, is_secure) in [
        // The address OneUptime is served at over HTTPS, whatever the proxies say.
        ("https", "1", "oneuptime.test", None, true),
        ("https", "1", "OneUptime.test:8443", Some("http"), true),
        // It speaks for no other address.
        ("https", "1", "oneuptime.acme.test", None, false),
        // A proxy of the operator's ended TLS.
        ("http", "1", "oneuptime.test", Some("https, http"), true),
        ("", "1", "oneuptime.test", Some("http"), false),
        // Where the operator has none, anybody could have said so.
        ("http", "0", "oneuptime.test", Some("https"), false),
        ("", "1", "oneuptime.test", None, false),
    ] {
        let env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("HOST", "oneuptime.test"),
            ("HTTP_PROTOCOL", protocol),
            ("TRUSTED_PROXY_HOPS", proxies),
        ]);
        let state = PgCloudMarketplaceState::from_env(store.clone(), &env);
        let app = build_pg_cloud_marketplace_api_router(Arc::new(state), ids.auth());
        let mut request = Request::post("/marketplace/purchase/dismiss").header("host", host);
        if let Some(forwarded) = forwarded {
            request = request.header("x-forwarded-proto", forwarded);
        }
        let answer = app.oneshot(request.body(Body::empty())?).await?;
        let cookies = cookies_of(answer.headers());
        assert_eq!(cookies.len(), 2);
        for cookie in cookies {
            assert_eq!(
                cookie.contains("; Secure"),
                is_secure,
                "{protocol} {proxies} {host} {forwarded:?}: {cookie}"
            );
        }
    }
    Ok(())
}
