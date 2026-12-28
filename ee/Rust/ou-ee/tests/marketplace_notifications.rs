//! AWS, Microsoft and Google Cloud's notifications about a OneUptime Cloud purchase (#15388), as
//! each marketplace sends them, on a live PostgreSQL, with stand-ins for AWS Marketplace's
//! Agreement and Metering services, Microsoft Entra and Microsoft Marketplace, and Google's token
//! endpoint, Procurement API and Service Control (`AwsMarketplaceInbound.ts`,
//! `AzureMarketplaceInbound.ts`, `GoogleCloudMarketplaceInbound.ts`, `MarketplaceAPI.ts`).
//!
//! A notification is acted on as the marketplace has the purchase when it is read back - never
//! as the notification says - and the effects are the requests each marketplace is sent, the
//! purchase and project rows, and the final usage report an ending bills.

#[path = "support/access_checks.rs"]
mod access_checks;
#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/put_off_check.rs"]
mod put_off_check;

use access_checks::AccessChecks;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_marketplace::{FakeMarketplace, Seen};
use google_service_account::service_account_key;
use http_body_util::BodyExt;
use identity::Identities;
use ou_billing::SubscriptionPlans;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_ee::cloud_marketplace_adapters::{
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    GoogleCloudMarketplaceAdapter,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureOperation, AzureSaasApi};
use ou_ee::marketplace::{
    build_pg_cloud_marketplace_api_router, PgCloudMarketplaceState, PgMarketplaceStore,
    AWS_EVENTS_SECRET_HEADER,
};
use ou_ee::marketplace_api::{
    marketplace_http_client, GoogleCloudEndpoints, GoogleCloudMarketplaceApi,
    GoogleServiceAccountKey, MARKETPLACE_HTTP_TIMEOUT,
};
use ou_ee::pg_billing::{PaygVerdict, PgBillingStore, PgPayAsYouGoService};
use ou_ee::plan_change_notices::{OperatorSlack, SubscriptionNotices};
use ou_notifications::slack::SlackClient;
use ou_telemetry::{PgBillingProjectAdmission, SystemClock};
use ou_testkit::TestPgDatabase;
use put_off_check::{PutOffChecks, SERVED_AGAIN};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EVENTS_SECRET: &str = "aws-events-secret-of-the-api-destination";
const MICROSOFT_BEARER: &str = "Bearer microsoft-webhook-bearer";
const PUSH_BEARER: &str = "Bearer pubsub-push-bearer";
const PRODUCT_CODE: &str = "prod-unn56dxklr4mw";
const LICENSE_ARN: &str = "arn:aws:license-manager::294406891311:license:l-0a1b2c3d4e5f6a7b8";
const NEW_LICENSE_ARN: &str = "arn:aws:license-manager::294406891311:license:l-9f8e7d6c5b4a3f2e1";
const BUYER_ACCOUNT: &str = "210987654321";
const AGREEMENT: &str = "agmt-4a5b6c7d8e9f0a1b2c3d4e5f";
const RENEWAL: &str = "agmt-renewal-0f1e2d3c4b5a6978";
const AZURE_SUBSCRIPTION: &str = "37f9dea2-4345-438f-b0bd-03d40d28c7e0";
const GOOGLE_ACCOUNT: &str = "E-1234-ABCD-5678";
const GOOGLE_SERVICE: &str = "oneuptime-cloud.endpoints.oneuptime-marketplace.cloud.goog";
const GOOGLE_CONSUMER: &str = "project_number:998877665544";
/// A plan this server has no price for: a project on it is billed its top-ups alone.
const UNPRICED_PLAN: &str = "plan_billed_by_its_top_ups";

/// OneUptime Cloud, selling through all three marketplaces, each played by a fake.
struct World {
    pool: PgPool,
    app: Router,
    aws: FakeMarketplace,
    microsoft: FakeMarketplace,
    entra: FakeMarketplace,
    google: FakeMarketplace,
    /// The channel where the people who run the server read of subscriptions.
    slack: FakeMarketplace,
    cache: Arc<dyn CacheBackend>,
    access: AccessChecks,
}

async fn world() -> TestResult<Option<(TestPgDatabase, World)>> {
    world_with(|_| {}).await
}

async fn world_with(
    customize: impl FnOnce(&mut CloudMarketplaceAdapters),
) -> TestResult<Option<(TestPgDatabase, World)>> {
    // What the handlers log is written, as a server writes it.
    ou_testkit::trace_everything();
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let aws = FakeMarketplace::default();
    let microsoft = FakeMarketplace::default();
    let entra = FakeMarketplace::default();
    let google = FakeMarketplace::default();
    let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
    let key = service_account_key(
        &RsaKeyPair::generate(KeySize::Rsa2048)?,
        "marketplace@oneuptime-marketplace.iam.gserviceaccount.com",
    )?;
    let google_origin = google.serve().await?;
    let mut adapters = CloudMarketplaceAdapters {
        aws: Some(
            AwsMarketplaceAdapter::new(
                AwsSellerApi::new(http.clone(), "AKIAOUSELLER", "seller-secret-access-key")
                    .with_origin(aws.serve().await?),
            )
            .with_product_code(PRODUCT_CODE),
        ),
        azure: Some(AzureMarketplaceAdapter::new(
            AzureSaasApi::new(
                http.clone(),
                "tenant-of-the-offer",
                "fulfillment-app",
                "secret",
            )
            .with_origins(&microsoft.serve().await?, &entra.serve().await?),
        )),
        google_cloud: Some(GoogleCloudMarketplaceAdapter::new(
            GoogleCloudMarketplaceApi::new(
                http,
                "oneuptime-marketplace",
                GoogleServiceAccountKey::parse(&key).ok_or("a key")?,
                Some(GOOGLE_SERVICE.to_string()),
            )
            .with_endpoints(GoogleCloudEndpoints {
                token_url: format!("{google_origin}/token"),
                procurement_base_url: format!("{google_origin}/procurement/v1"),
                service_control_base_url: format!("{google_origin}/control/v1"),
            }),
            GOOGLE_SERVICE,
            format!("{GOOGLE_SERVICE}/usage_units"),
        )),
        vercel: None,
    };
    customize(&mut adapters);
    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("AWS_MARKETPLACE_EVENTS_SECRET", EVENTS_SECRET),
        (
            "AZURE_MARKETPLACE_WEBHOOK_BEARER",
            "microsoft-webhook-bearer",
        ),
        ("GCP_MARKETPLACE_EVENTS_BEARER", "pubsub-push-bearer"),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID",
            "oneuptime-marketplace",
        ),
    ]);
    let slack = FakeMarketplace::default();
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let (access, plans) = AccessChecks::over(&pool);
    let notices = SubscriptionNotices {
        cache: Some(Arc::clone(&cache)),
        operator_slack: Some(OperatorSlack {
            webhook: slack.serve().await?,
            client: SlackClient::new("https://slack.test/api", false),
        }),
        plans,
    };
    let store = PgMarketplaceStore::new(pool.clone()).telling(notices);
    let mut state = PgCloudMarketplaceState::from_env(store, &env);
    state.adapters = Arc::new(adapters);
    let app = build_pg_cloud_marketplace_api_router(Arc::new(state), Identities::new().auth());
    Ok(Some((
        db,
        World {
            pool,
            app,
            aws,
            microsoft,
            entra,
            google,
            slack,
            cache,
            access,
        },
    )))
}

impl World {
    async fn post(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_vec()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// One EventBridge event, as the API destination delivers it.
    async fn aws_event(&self, event: Value) -> TestResult<(StatusCode, Value)> {
        self.post(
            "/marketplace/aws/events",
            &[(AWS_EVENTS_SECRET_HEADER, EVENTS_SECRET)],
            event.to_string().as_bytes(),
        )
        .await
    }

    /// One connection webhook call, as Microsoft makes it.
    async fn azure_webhook(&self, call: Value) -> TestResult<(StatusCode, Value)> {
        self.post(
            "/marketplace/azure/webhook",
            &[("authorization", MICROSOFT_BEARER)],
            call.to_string().as_bytes(),
        )
        .await
    }

    /// One Pub/Sub push of `event`, as the push subscription delivers it.
    async fn google_push(&self, event: Value) -> TestResult<(StatusCode, Value)> {
        let push = json!({
            "message": {
                "data": BASE64_STD.encode(event.to_string()),
                "messageId": "1234567890",
                "publishTime": "2026-12-18T10:00:00Z",
            },
            "subscription": "projects/oneuptime-marketplace/subscriptions/oneuptime-marketplace-events",
        });
        self.post(
            "/marketplace/google-cloud/events",
            &[("authorization", PUSH_BEARER)],
            push.to_string().as_bytes(),
        )
        .await
    }

    /// Microsoft's call that `action` happened to the subscription, which is in `state` when it
    /// is read back.
    async fn azure_says(&self, action: &str, state: &str) -> TestResult<(StatusCode, String)> {
        self.microsoft
            .answer_json(404, json!({ "error": "Operation not found" }));
        self.microsoft
            .answer_json(200, subscription(state, "pay-as-you-go", 1));
        let call = json!({
            "id": format!("op-{action}"),
            "subscriptionId": AZURE_SUBSCRIPTION,
            "action": action,
        });
        Ok(said(self.azure_webhook(call).await?))
    }

    fn entra_answers_a_token(&self) {
        self.entra.answer_json(
            200,
            json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": "entra-token" }),
        );
    }

    fn google_answers_a_token(&self) {
        self.google.answer_json(
            200,
            json!({ "access_token": "ya29.token", "expires_in": 3599 }),
        );
    }
}

/// What a test reads back off a purchase.
#[derive(Debug, PartialEq)]
struct Purchase {
    external_id: String,
    status: String,
    external_state: Option<String>,
    entitlement: Option<String>,
    customer: Option<String>,
    offer: Option<String>,
    plan: Option<String>,
    quantity: Option<i32>,
    usage_reporting_id: Option<String>,
    project_id: Option<Uuid>,
    usage_reported_until: Option<DateTime<Utc>>,
    unreported_usage_in_usd: f64,
    details: Option<Value>,
}

async fn purchase(pool: &PgPool, id: Uuid) -> TestResult<Purchase> {
    let row = sqlx::query(
        r#"SELECT "externalSubscriptionId", "status", "externalState", "externalEntitlementId",
                  "externalCustomerId", "externalOfferId", "externalPlanId", "quantity",
                  "usageReportingId", "projectId", "usageReportedUntil",
                  COALESCE("unreportedUsageInUSD", 0)::float8 AS "unreportedUsageInUSD",
                  "details"
           FROM "MarketplaceSubscription" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(Purchase {
        external_id: row.try_get("externalSubscriptionId")?,
        status: row.try_get("status")?,
        external_state: row.try_get("externalState")?,
        entitlement: row.try_get("externalEntitlementId")?,
        customer: row.try_get("externalCustomerId")?,
        offer: row.try_get("externalOfferId")?,
        plan: row.try_get("externalPlanId")?,
        quantity: row.try_get("quantity")?,
        usage_reporting_id: row.try_get("usageReportingId")?,
        project_id: row.try_get("projectId")?,
        usage_reported_until: row.try_get("usageReportedUntil")?,
        unreported_usage_in_usd: row.try_get("unreportedUsageInUSD")?,
        details: row.try_get("details")?,
    })
}

/// The purchase `marketplace` knows as `external_id`, `None` when none is recorded.
async fn purchase_known_as(
    pool: &PgPool,
    marketplace: &str,
    external_id: &str,
) -> TestResult<Option<(Uuid, Purchase)>> {
    let id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "MarketplaceSubscription"
           WHERE "marketplace" = $1 AND "externalSubscriptionId" = $2"#,
    )
    .bind(marketplace)
    .bind(external_id)
    .fetch_optional(pool)
    .await?;
    match id {
        Some(id) => Ok(Some((id, purchase(pool, id).await?))),
        None => Ok(None),
    }
}

/// The subscription status of the project a purchase pays for.
async fn project_status(pool: &PgPool, project: Uuid) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// A usage report of a purchase: its quantity, status, whether it is final, and the ID its
/// marketplace gave it.
async fn reports(
    pool: &PgPool,
    purchase: Uuid,
) -> TestResult<Vec<(i32, String, Value, Option<String>)>> {
    let rows = sqlx::query(
        r#"SELECT "quantity", "status", "breakdown", "externalReportId"
           FROM "MarketplaceUsageReport" WHERE "marketplaceSubscriptionId" = $1
           ORDER BY "periodEnd" ASC"#,
    )
    .bind(purchase)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let breakdown: Option<Value> = row.try_get("breakdown")?;
            Ok((
                row.try_get("quantity")?,
                row.try_get("status")?,
                breakdown.map_or(Value::Null, |breakdown| breakdown["isFinal"].clone()),
                row.try_get("externalReportId")?,
            ))
        })
        .collect()
}

/// A project billed through `marketplace`, on a plan with no price and with no monitors, so a
/// report bills its top-ups alone.
async fn project(pool: &PgPool, marketplace: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               _id, version, name, slug, "paymentProviderPlanId", "billingMarketplace",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
               "currentActiveMonitorsCount"
           )
           VALUES ($1, 1, 'Acme', $2, $3, $4, 'active', 'active', 0)"#,
    )
    .bind(id)
    .bind(format!("acme-{id}"))
    .bind(UNPRICED_PLAN)
    .bind(marketplace)
    .execute(pool)
    .await?;
    Ok(id)
}

/// What a purchase is recorded with.
#[derive(Clone, Copy)]
struct Seed<'a> {
    marketplace: &'a str,
    external_id: &'a str,
    customer: Option<&'a str>,
    entitlement: Option<&'a str>,
    plan: Option<&'a str>,
    reporting_id: Option<&'a str>,
    status: &'a str,
    project: Option<Uuid>,
}

impl<'a> Seed<'a> {
    fn aws(project: Option<Uuid>) -> Self {
        Self {
            marketplace: "AWS",
            external_id: LICENSE_ARN,
            customer: Some(BUYER_ACCOUNT),
            entitlement: Some(AGREEMENT),
            plan: None,
            reporting_id: None,
            status: if project.is_some() {
                "Active"
            } else {
                "Pending"
            },
            project,
        }
    }

    fn azure(project: Option<Uuid>) -> Self {
        Self {
            marketplace: "Azure",
            external_id: AZURE_SUBSCRIPTION,
            customer: Some("buyer-tenant"),
            entitlement: None,
            plan: Some("pay-as-you-go"),
            ..Self::aws(project)
        }
    }

    fn google(project: Option<Uuid>) -> Self {
        Self {
            marketplace: "GoogleCloud",
            external_id: GOOGLE_ACCOUNT,
            customer: Some(GOOGLE_ACCOUNT),
            entitlement: Some("ent-1"),
            plan: Some("pay-as-you-go"),
            reporting_id: Some(GOOGLE_CONSUMER),
            ..Self::aws(project)
        }
    }
}

/// The purchase, billed up to ten minutes ago when it pays for a project, with a top-up of
/// 1.23 dollars bought since: a final report bills 123 units.
async fn seed(pool: &PgPool, seed: Seed<'_>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let reported_until: Option<DateTime<Utc>> = seed
        .project
        .map(|_| Utc::now() - ChronoDuration::minutes(10));
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription" (
               _id, version, marketplace, "externalSubscriptionId", "externalCustomerId",
               "externalEntitlementId", "externalPlanId", "usageReportingId", status,
               "projectId", "linkedAt", "usageReportedUntil", "unreportedUsageInUSD",
               "isUsageMetered"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, 0, true)"#,
    )
    .bind(id)
    .bind(seed.marketplace)
    .bind(seed.external_id)
    .bind(seed.customer)
    .bind(seed.entitlement)
    .bind(seed.plan)
    .bind(seed.reporting_id)
    .bind(seed.status)
    .bind(seed.project)
    .bind(reported_until)
    .execute(pool)
    .await?;
    if let Some(project) = seed.project {
        sqlx::query(
            r#"INSERT INTO "MarketplaceCharge" (
                   _id, version, "marketplaceSubscriptionId", "projectId", marketplace,
                   "balanceType", "amountInUSD"
               )
               VALUES ($1, 1, $2, $3, $4, 'SmsOrCallBalance', 1.23)"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(project)
        .bind(seed.marketplace)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

fn eventbridge(detail_type: &str, detail: Value) -> Value {
    json!({
        "version": "0",
        "id": Uuid::new_v4().to_string(),
        "detail-type": detail_type,
        "source": "aws.agreement-marketplace",
        "account": "294406891311",
        "time": "2026-12-18T10:00:00Z",
        "region": "us-east-1",
        "resources": [],
        "detail": detail,
    })
}

/// What AWS says of an agreement, as `DescribeAgreement` answers.
fn agreement(id: &str, status: &str) -> Value {
    json!({
        "agreementId": id,
        "status": status,
        "acceptor": { "accountId": BUYER_ACCOUNT },
        "proposalSummary": { "offerId": "offer-public" },
    })
}

/// The `x-amz-target` of each request AWS was sent.
fn aws_operations(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .map(|seen| seen.header("x-amz-target"))
        .collect()
}

/// A SaaS subscription, as Microsoft answers it.
fn subscription(status: &str, plan: &str, quantity: u32) -> Value {
    json!({
        "id": AZURE_SUBSCRIPTION,
        "name": "Acme's OneUptime",
        "offerId": "oneuptime-cloud",
        "planId": plan,
        "quantity": quantity,
        "saasSubscriptionStatus": status,
        "beneficiary": { "emailId": "ada@acme.test", "tenantId": "buyer-tenant" },
        "purchaser": { "emailId": "ada@acme.test", "tenantId": "buyer-tenant" },
        "isFreeTrial": false,
        "isTest": false,
        "autoRenew": true,
    })
}

/// An entitlement - an order - as the Procurement API answers it.
fn entitlement(id: &str, state: &str, product: &str, pending_plan: Option<&str>) -> Value {
    json!({
        "name": format!("providers/oneuptime-marketplace/entitlements/{id}"),
        "account": format!("providers/oneuptime-marketplace/accounts/{GOOGLE_ACCOUNT}"),
        "provider": "oneuptime-marketplace",
        "product": product,
        "plan": "pay-as-you-go",
        "newPendingPlan": pending_plan,
        "state": state,
        "usageReportingId": GOOGLE_CONSUMER,
        "createTime": "2026-12-01T10:00:00Z",
        "updateTime": "2026-12-18T10:00:00Z",
    })
}

fn google_event(event_type: &str, entitlement_id: Option<&str>) -> Value {
    json!({
        "eventId": Uuid::new_v4().to_string(),
        "eventType": event_type,
        "providerId": "oneuptime-marketplace",
        "entitlement": entitlement_id.map(|id| json!({ "id": id, "updateTime": "2026-12-18T10:00:00Z" })),
    })
}

/// The path of each request Google was sent, the token's left out.
fn google_paths(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .map(|seen| format!("{} {}", seen.method, seen.uri))
        .filter(|request| request != "POST /token")
        .collect()
}

const RECEIVED: (StatusCode, &str) = (StatusCode::OK, r#"{"received":true}"#);

fn said(answer: (StatusCode, Value)) -> (StatusCode, String) {
    (answer.0, answer.1.to_string())
}

fn received() -> (StatusCode, String) {
    (RECEIVED.0, RECEIVED.1.to_string())
}

// ============================================================================
// AWS Marketplace
// ============================================================================

/// A License Updated event records the purchase as AWS has its agreement: a buyer's new
/// purchase is recorded Pending, as nobody has linked it to a project, however active AWS
/// says the agreement is; a purchase billing a project follows the agreement, back to Active
/// from a suspension; an agreement AWS no longer has records no status at all.
#[tokio::test]
async fn a_license_is_recorded_as_aws_has_its_agreement() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let updated = |license: &str, agreement_id: &str, product: &str| {
        eventbridge(
            "License Updated",
            json!({
                "agreement": { "id": agreement_id, "intent": "NEW", "status": "SUSPENDED" },
                "license": { "arn": license },
                "acceptor": { "accountId": BUYER_ACCOUNT },
                "product": { "id": "prod-id", "code": product },
                "offer": { "id": "offer-public" },
            }),
        )
    };

    // A new buyer: recorded Pending, with what AWS and the event said of it.
    world.aws.answer_json(200, agreement(AGREEMENT, "ACTIVE"));
    assert_eq!(
        said(
            world
                .aws_event(updated(LICENSE_ARN, AGREEMENT, PRODUCT_CODE))
                .await?
        ),
        received()
    );
    assert_eq!(
        aws_operations(&world.aws.seen()),
        ["AWSMPCommerceService_v20200301.DescribeAgreement"]
    );
    assert_eq!(
        world.aws.last().map(|seen| seen.json()),
        Some(json!({ "agreementId": AGREEMENT }))
    );
    let (id, recorded) = purchase_known_as(pool, "AWS", LICENSE_ARN)
        .await?
        .ok_or("the purchase is recorded")?;
    assert_eq!(
        (
            recorded.status.as_str(),
            recorded.external_state.as_deref(),
            recorded.entitlement.as_deref(),
            recorded.customer.as_deref(),
            recorded.offer.as_deref(),
        ),
        (
            "Pending",
            Some("ACTIVE"),
            Some(AGREEMENT),
            Some(BUYER_ACCOUNT),
            Some("offer-public")
        )
    );
    let details = recorded.details.ok_or("its details")?;
    assert_eq!(
        (
            &details["agreementId"],
            &details["offerId"],
            &details["productCode"]
        ),
        (
            &json!(AGREEMENT),
            &json!("offer-public"),
            &json!(PRODUCT_CODE)
        )
    );
    assert!(details["licenseUpdatedAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));

    // Linked to a project and suspended meanwhile: active again as AWS has it, and so is the
    // project.
    let project = project(pool, "AWS").await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET "projectId" = $2, "status" = 'Suspended' WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid' WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    world.aws.answer_json(200, agreement(AGREEMENT, "ACTIVE"));
    assert_eq!(
        said(
            world
                .aws_event(updated(LICENSE_ARN, AGREEMENT, PRODUCT_CODE))
                .await?
        ),
        received()
    );
    assert_eq!(purchase(pool, id).await?.status, "Active");
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("active")
    );

    // An agreement AWS does not have: nothing is said of where the purchase stands.
    world.aws.answer_json(
        400,
        json!({ "__type": "ResourceNotFoundException", "message": "Agreement not found" }),
    );
    assert_eq!(
        said(
            world
                .aws_event(updated(LICENSE_ARN, AGREEMENT, PRODUCT_CODE))
                .await?
        ),
        received()
    );
    let unchanged = purchase(pool, id).await?;
    assert_eq!(
        (
            unchanged.status.as_str(),
            unchanged.external_state.as_deref()
        ),
        ("Active", Some("ACTIVE"))
    );

    // Another product's license, or an event without a license or an agreement: AWS is asked
    // nothing, and nothing is recorded.
    world.aws.clear();
    for event in [
        updated(NEW_LICENSE_ARN, RENEWAL, "prod-another-product"),
        eventbridge(
            "License Updated",
            json!({ "license": { "arn": NEW_LICENSE_ARN } }),
        ),
        eventbridge("License Updated", json!({ "agreement": { "id": RENEWAL } })),
    ] {
        assert_eq!(said(world.aws_event(event).await?), received());
    }
    assert!(world.aws.seen().is_empty());
    assert_eq!(purchase_known_as(pool, "AWS", NEW_LICENSE_ARN).await?, None);
    Ok(())
}

/// A renewal grants a new license under a new agreement that continues the old one: the
/// Purchase Agreement Created event moves the purchase onto the new agreement, and its License
/// Updated event onto the new license, so the same purchase carries on billing the project.
#[tokio::test]
async fn a_renewed_purchase_carries_on_under_its_new_agreement_and_license() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "AWS").await?;
    let id = seed(pool, Seed::aws(Some(project))).await?;

    // Created events that continue nothing, or nothing on record, change nothing.
    for detail in [
        json!({ "agreement": { "id": RENEWAL } }),
        json!({ "agreement": { "previousAgreementId": AGREEMENT } }),
        json!({ "agreement": { "id": RENEWAL, "previousAgreementId": "agmt-of-somebody-else" } }),
    ] {
        assert_eq!(
            said(
                world
                    .aws_event(eventbridge(
                        "Purchase Agreement Created - Manufacturer",
                        detail
                    ))
                    .await?
            ),
            received()
        );
    }
    assert_eq!(
        purchase(pool, id).await?.entitlement.as_deref(),
        Some(AGREEMENT)
    );
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "Purchase Agreement Created - Manufacturer",
                    json!({ "agreement": { "id": RENEWAL, "previousAgreementId": AGREEMENT, "intent": "RENEW" } }),
                ))
                .await?
        ),
        received()
    );
    assert_eq!(
        purchase(pool, id).await?.entitlement.as_deref(),
        Some(RENEWAL)
    );

    world.aws.answer_json(200, agreement(RENEWAL, "ACTIVE"));
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "License Updated",
                    json!({
                        "agreement": { "id": RENEWAL },
                        "license": { "arn": NEW_LICENSE_ARN },
                        "acceptor": { "accountId": BUYER_ACCOUNT },
                    }),
                ))
                .await?
        ),
        received()
    );
    let renewed = purchase(pool, id).await?;
    assert_eq!(
        (
            renewed.external_id.as_str(),
            renewed.entitlement.as_deref(),
            renewed.status.as_str(),
            renewed.project_id
        ),
        (NEW_LICENSE_ARN, Some(RENEWAL), "Active", Some(project))
    );
    assert_eq!(purchase_known_as(pool, "AWS", LICENSE_ARN).await?, None);
    Ok(())
}

/// If AWS EventBridge delivers `License Updated` for a renewal before `Purchase Agreement
/// Created`, `License Updated` creates an unlinked `Pending` placeholder row. When
/// `Purchase Agreement Created` arrives next, it must fold that placeholder's new license ARN
/// and facts onto the existing linked purchase and delete the orphan row atomically.
#[tokio::test]
async fn an_out_of_order_aws_renewal_merges_the_new_license_onto_the_existing_purchase(
) -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "AWS").await?;
    let id = seed(pool, Seed::aws(Some(project))).await?;

    // 1. Out-of-order: License Updated for the renewed agreement arrives first.
    world.aws.answer_json(200, agreement(RENEWAL, "ACTIVE"));
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "License Updated",
                    json!({
                        "agreement": { "id": RENEWAL },
                        "license": { "arn": NEW_LICENSE_ARN },
                        "acceptor": { "accountId": BUYER_ACCOUNT },
                        "product": { "code": PRODUCT_CODE },
                        "offer": { "id": "offer-renewal" },
                    }),
                ))
                .await?
        ),
        received()
    );
    let (orphan_id, orphan) = purchase_known_as(pool, "AWS", NEW_LICENSE_ARN)
        .await?
        .ok_or("placeholder row created before agreement event")?;
    assert_ne!(orphan_id, id);
    assert_eq!(
        (
            orphan.status.as_str(),
            orphan.project_id,
            orphan.entitlement.as_deref()
        ),
        ("Pending", None, Some(RENEWAL))
    );

    // 2. Purchase Agreement Created arrives next: folds the orphan onto the linked purchase.
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "Purchase Agreement Created - Manufacturer",
                    json!({ "agreement": { "id": RENEWAL, "previousAgreementId": AGREEMENT, "intent": "RENEW" } }),
                ))
                .await?
        ),
        received()
    );
    let renewed = purchase(pool, id).await?;
    assert_eq!(
        (
            renewed.external_id.as_str(),
            renewed.entitlement.as_deref(),
            renewed.status.as_str(),
            renewed.project_id,
            renewed.offer.as_deref(),
            renewed.external_state.as_deref(),
        ),
        (
            NEW_LICENSE_ARN,
            Some(RENEWAL),
            "Active",
            Some(project),
            Some("offer-renewal"),
            Some("ACTIVE"),
        )
    );
    let details = renewed.details.ok_or("renewal details merged")?;
    assert_eq!(details["agreementId"], json!(RENEWAL));
    assert_eq!(details["offerId"], json!("offer-renewal"));

    // No orphan row left behind; old license ARN is gone; lookup by new license returns P1.
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MarketplaceSubscription" WHERE "marketplace" = 'AWS'"#,
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 1);
    assert_eq!(purchase_known_as(pool, "AWS", LICENSE_ARN).await?, None);
    let (found_id, _) = purchase_known_as(pool, "AWS", NEW_LICENSE_ARN)
        .await?
        .ok_or("renewed purchase found by new license")?;
    assert_eq!(found_id, id);

    // A late License Deprovisioned for the old license ARN no longer touches P1.
    world.aws.clear();
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "License Deprovisioned",
                    json!({ "license": { "arn": LICENSE_ARN }, "agreement": { "id": AGREEMENT } }),
                ))
                .await?
        ),
        received()
    );
    assert!(world.aws.seen().is_empty());
    assert_eq!(purchase(pool, id).await?.status, "Active");
    Ok(())
}

/// A deprovisioned license, or an ended agreement, ends the purchase only once AWS says the
/// agreement ended - one renewed or replaced carries on - and the usage since the last hourly
/// report is billed first, within AWS's hour.
#[tokio::test]
async fn an_ending_on_aws_bills_its_last_usage_first() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "AWS").await?;
    let id = seed(pool, Seed::aws(Some(project))).await?;
    let deprovisioned = eventbridge(
        "License Deprovisioned",
        json!({ "license": { "arn": LICENSE_ARN }, "agreement": { "id": AGREEMENT } }),
    );

    // Renewed, not ended: nothing changes, nothing is billed.
    world.aws.answer_json(200, agreement(AGREEMENT, "RENEWED"));
    assert_eq!(
        said(world.aws_event(deprovisioned.clone()).await?),
        received()
    );
    assert_eq!(purchase(pool, id).await?.status, "Active");
    assert!(reports(pool, id).await?.is_empty());

    // AWS cannot be asked: delivered again later, nothing changed.
    world
        .aws
        .answer_json(500, json!({ "__type": "InternalServiceErrorException" }));
    assert_eq!(
        said(world.aws_event(deprovisioned.clone()).await?),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "message": "Please retry." }).to_string()
        )
    );
    assert_eq!(purchase(pool, id).await?.status, "Active");

    // Ended: the last usage is metered, then the purchase and its project are cancelled.
    world.aws.clear();
    world
        .aws
        .answer_json(200, agreement(AGREEMENT, "CANCELLED"));
    world.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "record-final" }], "UnprocessedRecords": [] }),
    );
    assert_eq!(
        said(world.aws_event(deprovisioned.clone()).await?),
        received()
    );
    let seen = world.aws.seen();
    assert_eq!(
        aws_operations(&seen),
        [
            "AWSMPCommerceService_v20200301.DescribeAgreement",
            "AWSMPMeteringService.BatchMeterUsage"
        ]
    );
    let metered = seen.get(1).map(Seen::json).unwrap_or_default();
    assert_eq!(
        (
            &metered["UsageRecords"][0]["LicenseArn"],
            &metered["UsageRecords"][0]["CustomerAWSAccountId"],
            &metered["UsageRecords"][0]["Quantity"],
        ),
        (&json!(LICENSE_ARN), &json!(BUYER_ACCOUNT), &json!(123))
    );
    assert_eq!(
        reports(pool, id).await?,
        [(
            123,
            "Reported".to_string(),
            json!(true),
            Some("record-final".to_string())
        )]
    );
    let ended = purchase(pool, id).await?;
    assert_eq!(
        (ended.status.as_str(), ended.external_state.as_deref()),
        ("Cancelled", Some("License Deprovisioned"))
    );
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("canceled")
    );

    // Ended already: AWS is asked nothing more.
    world.aws.clear();
    assert_eq!(said(world.aws_event(deprovisioned).await?), received());
    assert!(world.aws.seen().is_empty());
    Ok(())
}

/// A Purchase Agreement Ended event finds the purchase by its agreement; one AWS no longer has
/// ends it as well, and so does one ended on a purchase whose agreement is not known.
#[tokio::test]
async fn an_ended_agreement_ends_the_purchase_it_bills() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "AWS").await?;
    let id = seed(pool, Seed::aws(Some(project))).await?;
    world.aws.answer_json(200, agreement(AGREEMENT, "EXPIRED"));
    world.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "record-expired" }] }),
    );
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "Purchase Agreement Ended - Manufacturer",
                    json!({ "agreement": { "id": AGREEMENT, "status": "EXPIRED" } }),
                ))
                .await?
        ),
        received()
    );
    assert_eq!(
        (
            purchase(pool, id).await?.status,
            reports(pool, id).await?.len()
        ),
        ("Cancelled".to_string(), 1)
    );

    // Not linked to a project, and without an agreement: ended without asking AWS, with
    // nothing to bill.
    let pending = seed(
        pool,
        Seed {
            external_id: NEW_LICENSE_ARN,
            entitlement: None,
            ..Seed::aws(None)
        },
    )
    .await?;
    world.aws.clear();
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "License Deprovisioned",
                    json!({ "license": { "arn": NEW_LICENSE_ARN } }),
                ))
                .await?
        ),
        received()
    );
    assert!(world.aws.seen().is_empty());
    assert_eq!(purchase(pool, pending).await?.status, "Cancelled");

    // An agreement AWS no longer has has ended.
    let gone = seed(
        pool,
        Seed {
            external_id: "arn:aws:license-manager::294406891311:license:l-gone",
            entitlement: Some("agmt-gone"),
            ..Seed::aws(None)
        },
    )
    .await?;
    world
        .aws
        .answer_json(404, json!({ "__type": "ResourceNotFoundException" }));
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "Purchase Agreement Ended - Manufacturer",
                    json!({ "agreement": { "id": "agmt-gone" } }),
                ))
                .await?
        ),
        received()
    );
    assert_eq!(purchase(pool, gone).await?.status, "Cancelled");

    // Nothing on record, or nothing to find it by: acknowledged.
    world.aws.clear();
    for event in [
        eventbridge(
            "Purchase Agreement Ended - Manufacturer",
            json!({ "agreement": { "id": "agmt-nobody" } }),
        ),
        eventbridge("Purchase Agreement Ended - Manufacturer", json!({})),
        eventbridge(
            "License Deprovisioned",
            json!({ "agreement": { "id": AGREEMENT } }),
        ),
    ] {
        assert_eq!(said(world.aws_event(event).await?), received());
    }
    assert!(world.aws.seen().is_empty());
    Ok(())
}

/// What needs nothing - an advisory, which a person looks at, an event AWS may add later, one
/// of another source - is acknowledged; what is not an EventBridge event is refused; a secret
/// that is not the API destination's is refused; an answer AWS will not change is acknowledged,
/// not delivered again for hours.
#[tokio::test]
async fn what_aws_sends_that_needs_nothing_is_acknowledged() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    for event in [
        eventbridge(
            "Purchase Agreement Advisory - Manufacturer",
            json!({ "agreement": { "id": AGREEMENT }, "acceptor": { "accountId": BUYER_ACCOUNT } }),
        ),
        eventbridge("Purchase Agreement Advisory - Manufacturer", json!({})),
        eventbridge(
            "Purchase Agreement Amended - Manufacturer",
            json!({ "agreement": { "id": AGREEMENT } }),
        ),
        json!({ "detail-type": "License Updated", "source": "aws.marketplace", "detail": {} }),
    ] {
        assert_eq!(said(world.aws_event(event).await?), received());
    }
    assert!(world.aws.seen().is_empty());
    assert_eq!(
        said(
            world
                .post(
                    "/marketplace/aws/events",
                    &[(AWS_EVENTS_SECRET_HEADER, EVENTS_SECRET)],
                    b"[]"
                )
                .await?
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({ "message": "Not an EventBridge event." }).to_string()
        )
    );
    assert_eq!(
        said(
            world
                .post(
                    "/marketplace/aws/events",
                    &[(AWS_EVENTS_SECRET_HEADER, "guessed")],
                    b"{}"
                )
                .await?
        ),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": "Not authorized." }).to_string()
        )
    );
    // The seller's key may not read agreements: logged, and acknowledged.
    world.aws.answer_json(
        400,
        json!({ "__type": "AccessDeniedException", "message": "denied" }),
    );
    assert_eq!(
        said(
            world
                .aws_event(eventbridge(
                    "License Updated",
                    json!({ "agreement": { "id": AGREEMENT }, "license": { "arn": LICENSE_ARN } }),
                ))
                .await?
        ),
        received()
    );
    assert_eq!(
        purchase_known_as(&world.pool, "AWS", LICENSE_ARN).await?,
        None
    );
    Ok(())
}

/// A server that does not sell through a marketplace answers its notifications 404, as Node's
/// did: it has nothing to read the purchase back with.
#[tokio::test]
async fn a_marketplace_this_server_does_not_sell_through_is_not_found() -> TestResult {
    let Some((_db, world)) = world_with(|adapters| {
        *adapters = CloudMarketplaceAdapters::default();
    })
    .await?
    else {
        return Ok(());
    };
    assert_eq!(
        world
            .aws_event(eventbridge("License Updated", json!({})))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        world
            .azure_webhook(
                json!({ "id": "op-1", "subscriptionId": AZURE_SUBSCRIPTION, "action": "Suspend" })
            )
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        world
            .google_push(google_event("ENTITLEMENT_ACTIVE", Some("ent-1")))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

// ============================================================================
// Microsoft Marketplace
// ============================================================================

/// A plan change, a quantity change and a reinstatement Microsoft waits on are accepted, then
/// the subscription is read back and recorded with what the operation changed it to; a
/// suspension follows the subscription as Microsoft has it, and so does the project.
#[tokio::test]
async fn a_microsoft_operation_is_accepted_and_the_subscription_read_back() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "Azure").await?;
    let id = seed(pool, Seed::azure(Some(project))).await?;
    world.entra_answers_a_token();
    let call = |operation: &str, action: &str| {
        json!({
            "id": operation,
            "activityId": Uuid::new_v4().to_string(),
            "publisherId": "oneupitme",
            "offerId": "oneuptime-cloud",
            "planId": "a-plan-the-payload-says",
            "quantity": 99,
            "subscriptionId": AZURE_SUBSCRIPTION,
            "timeStamp": "2026-12-18T10:00:00Z",
            "action": action,
            "status": "InProgress",
            "operationRequestSource": "Azure",
        })
    };

    // ChangePlan: accepted, and the plan is the operation's.
    world.microsoft.answer_json(
        200,
        json!({ "id": "op-plan", "subscriptionId": AZURE_SUBSCRIPTION, "action": "ChangePlan", "planId": "enterprise-private", "status": "InProgress" }),
    );
    world.microsoft.answer_json(200, json!({}));
    world
        .microsoft
        .answer_json(200, subscription("Subscribed", "pay-as-you-go", 1));
    assert_eq!(
        said(world.azure_webhook(call("op-plan", "ChangePlan")).await?),
        received()
    );
    let seen = world.microsoft.seen();
    let requests: Vec<(String, String)> = seen
        .iter()
        .map(|seen| (seen.method.clone(), seen.uri.clone()))
        .collect();
    let operation = format!(
        "/api/saas/subscriptions/{AZURE_SUBSCRIPTION}/operations/op-plan?api-version=2018-08-31"
    );
    assert_eq!(
        requests,
        [
            ("GET".to_string(), operation.clone()),
            ("PATCH".to_string(), operation),
            (
                "GET".to_string(),
                format!("/api/saas/subscriptions/{AZURE_SUBSCRIPTION}?api-version=2018-08-31")
            ),
        ]
    );
    assert_eq!(
        seen.get(1).map(Seen::json),
        Some(json!({ "status": "Success" }))
    );
    assert!(seen
        .iter()
        .all(|seen| seen.header("authorization") == "Bearer entra-token"));
    let changed = purchase(pool, id).await?;
    assert_eq!(
        (
            changed.plan.as_deref(),
            changed.status.as_str(),
            changed.external_state.as_deref()
        ),
        (Some("enterprise-private"), "Active", Some("Subscribed"))
    );

    // ChangeQuantity: accepted, and the quantity is the operation's.
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "id": "op-qty", "action": "ChangeQuantity", "quantity": 25, "status": "InProgress" }),
    );
    world.microsoft.answer_json(200, json!({}));
    world
        .microsoft
        .answer_json(200, subscription("Subscribed", "enterprise-private", 1));
    assert_eq!(
        said(
            world
                .azure_webhook(call("op-qty", "ChangeQuantity"))
                .await?
        ),
        received()
    );
    assert_eq!(world.microsoft.seen().len(), 3);
    assert_eq!(purchase(pool, id).await?.quantity, Some(25));

    // An operation that says nothing to change to, or one Microsoft no longer waits on: the
    // subscription is recorded as Microsoft has it, and nothing is accepted.
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "action": "ChangePlan", "status": "InProgress" }),
    );
    world.microsoft.answer_json(200, json!({}));
    world
        .microsoft
        .answer_json(200, subscription("Subscribed", "pay-as-you-go", 2));
    assert_eq!(
        said(world.azure_webhook(call("op-plan-2", "ChangePlan")).await?),
        received()
    );
    let read_back = purchase(pool, id).await?;
    assert_eq!(
        (read_back.plan.as_deref(), read_back.quantity),
        (Some("pay-as-you-go"), Some(2))
    );
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "action": "ChangeQuantity", "status": "InProgress" }),
    );
    world.microsoft.answer_json(200, json!({}));
    world
        .microsoft
        .answer_json(200, subscription("Subscribed", "pay-as-you-go", 3));
    assert_eq!(
        said(
            world
                .azure_webhook(call("op-qty-2", "ChangeQuantity"))
                .await?
        ),
        received()
    );
    assert_eq!(purchase(pool, id).await?.quantity, Some(3));
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "action": "ChangePlan", "planId": "not-taken", "status": "Succeeded" }),
    );
    world
        .microsoft
        .answer_json(200, subscription("Subscribed", "pay-as-you-go", 3));
    assert_eq!(
        said(world.azure_webhook(call("op-plan-3", "ChangePlan")).await?),
        received()
    );
    assert_eq!(
        world
            .microsoft
            .seen()
            .iter()
            .map(|seen| seen.method.as_str())
            .collect::<Vec<_>>(),
        ["GET", "GET"]
    );
    assert_eq!(
        purchase(pool, id).await?.plan.as_deref(),
        Some("pay-as-you-go")
    );

    // Suspend: as Microsoft has the subscription, whatever the payload says; the project is
    // unpaid.
    world.microsoft.clear();
    world
        .microsoft
        .answer_json(404, json!({ "error": "Operation not found" }));
    world
        .microsoft
        .answer_json(200, subscription("Suspended", "pay-as-you-go", 3));
    assert_eq!(
        said(world.azure_webhook(call("op-susp", "Suspend")).await?),
        received()
    );
    assert_eq!(purchase(pool, id).await?.status, "Suspended");
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("unpaid")
    );

    // Reinstate: accepting it is what reinstates it, though the read still says suspended.
    // Reinstatement advances usageReportedUntil to now and clears carried cents so the
    // suspended gap is never billed (#16295).
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET "usageReportedUntil" = NOW() - INTERVAL '5 days',
               "unreportedUsageInUSD" = 0.0045
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    let before_reinstate = Utc::now() - ChronoDuration::seconds(2);
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "id  ": "op-rein", "action": "Reinstate", "status": "InProgress" }),
    );
    world.microsoft.answer_json(200, json!({}));
    world
        .microsoft
        .answer_json(200, subscription("Suspended", "pay-as-you-go", 3));
    assert_eq!(
        said(world.azure_webhook(call("op-rein", "Reinstate")).await?),
        received()
    );
    assert_eq!(
        world
            .microsoft
            .seen()
            .get(1)
            .map(|seen| seen.method.clone())
            .as_deref(),
        Some("PATCH")
    );
    let reinstated = purchase(pool, id).await?;
    assert_eq!(reinstated.status, "Active");
    assert!(
        reinstated
            .usage_reported_until
            .is_some_and(|at| at >= before_reinstate),
        "reinstatement should advance usageReportedUntil: {reinstated:?}"
    );
    assert_eq!(reinstated.unreported_usage_in_usd, 0.0);
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("active")
    );
    // Only the first call asked Entra for a token.
    assert_eq!(world.entra.seen().len(), 1);
    Ok(())
}

/// An unsubscription bills the usage since the last hourly report before the purchase stops
/// being billable, then the purchase and its project are cancelled; one cancelled already is
/// not billed again.
#[tokio::test]
async fn an_unsubscription_bills_its_last_usage_first() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "Azure").await?;
    let id = seed(pool, Seed::azure(Some(project))).await?;
    world.entra_answers_a_token();
    let unsubscribe = json!({ "id": "op-unsub", "subscriptionId": AZURE_SUBSCRIPTION, "action": "Unsubscribe", "status": "Succeeded" });
    world.microsoft.answer_json(
        200,
        json!({ "id": "op-unsub", "action": "Unsubscribe", "status": "Succeeded" }),
    );
    world
        .microsoft
        .answer_json(200, subscription("Unsubscribed", "pay-as-you-go", 1));
    world.microsoft.answer_json(
        200,
        json!({ "count": 1, "result": [{ "usageEventId": "event-final", "status": "Accepted", "resourceId": AZURE_SUBSCRIPTION, "quantity": 123 }] }),
    );
    assert_eq!(
        said(world.azure_webhook(unsubscribe.clone()).await?),
        received()
    );
    let seen = world.microsoft.seen();
    assert_eq!(
        seen.iter()
            .map(|seen| seen.uri.split('?').next().unwrap_or_default().to_string())
            .collect::<Vec<_>>(),
        [
            format!("/api/saas/subscriptions/{AZURE_SUBSCRIPTION}/operations/op-unsub"),
            format!("/api/saas/subscriptions/{AZURE_SUBSCRIPTION}"),
            "/api/batchUsageEvent".to_string(),
        ]
    );
    let event = seen.get(2).map(Seen::json).unwrap_or_default();
    assert_eq!(
        (
            &event["request"][0]["resourceId"],
            &event["request"][0]["quantity"],
            &event["request"][0]["planId"]
        ),
        (
            &json!(AZURE_SUBSCRIPTION),
            &json!(123),
            &json!("pay-as-you-go")
        )
    );
    assert_eq!(
        reports(pool, id).await?,
        [(
            123,
            "Reported".to_string(),
            json!(true),
            Some("event-final".to_string())
        )]
    );
    let ended = purchase(pool, id).await?;
    assert_eq!(
        (ended.status.as_str(), ended.external_state.as_deref()),
        ("Cancelled", Some("Unsubscribed"))
    );
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("canceled")
    );

    // Delivered again: nothing more is billed.
    world.microsoft.clear();
    world.microsoft.answer_json(
        200,
        json!({ "id": "op-unsub", "action": "Unsubscribe", "status": "Succeeded" }),
    );
    world
        .microsoft
        .answer_json(200, subscription("Unsubscribed", "pay-as-you-go", 1));
    assert_eq!(said(world.azure_webhook(unsubscribe).await?), received());
    assert_eq!(world.microsoft.seen().len(), 2);
    assert_eq!(reports(pool, id).await?.len(), 1);

    // A purchase nobody linked, auto-activated by Microsoft: recorded, never Active.
    world.microsoft.clear();
    let buyer = "8b3c2f1e-2d4a-4c6b-9e8f-0a1b2c3d4e5f";
    world
        .microsoft
        .answer_json(200, json!({ "action": "Subscribe", "status": "Succeeded" }));
    let mut subscribed = subscription("Subscribed", "pay-as-you-go", 1);
    subscribed["id"] = json!(buyer);
    world.microsoft.answer_json(200, subscribed);
    assert_eq!(
        said(
            world
                .azure_webhook(
                    json!({ "id": "op-sub", "subscriptionId": buyer, "action": "Subscribe" })
                )
                .await?
        ),
        received()
    );
    let (_, auto) = purchase_known_as(pool, "Azure", buyer)
        .await?
        .ok_or("recorded")?;
    assert_eq!(
        (auto.status.as_str(), auto.external_state.as_deref()),
        ("Pending", Some("Subscribed"))
    );
    Ok(())
}

/// Microsoft suspends a purchase, has it active again and ends it. The people who run the server
/// read of each change once, with the project's plan and status. And from that moment the project
/// may use what is billed by usage or may not, whatever was answered just before: both to the
/// telemetry it sends and to who asks the Enterprise Edition's billing (#17389). So is its next
/// request answered or refused (#17594).
#[tokio::test]
async fn a_change_of_a_purchase_is_told_and_decides_at_once_what_the_project_may_use() -> TestResult
{
    let (_db, world) = ou_testkit::or_skip!(world().await?);
    let pool = &world.pool;
    let project = project(pool, "Azure").await?;
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Growth' WHERE _id = $1"#)
        .bind(project)
        .execute(pool)
        .await?;
    seed(pool, Seed::azure(Some(project))).await?;
    world.entra_answers_a_token();
    let telemetry = PgBillingProjectAdmission::new(
        pool.clone(),
        true,
        SubscriptionPlans::default(),
        None,
        Some(Arc::clone(&world.cache)),
        Arc::new(SystemClock),
    );
    let billing = PgPayAsYouGoService::new(
        Arc::new(PgBillingStore::new(pool.clone())),
        Some(Arc::clone(&world.cache)),
        SubscriptionPlans::default(),
    );
    let project_key = project.to_string();
    // The billing's answer is kept in the cache, where the telemetry's check reads it.
    let may_use = || async {
        let billing = billing
            .evaluate_verdict(project, true, None, false, Utc::now())
            .await?;
        let telemetry = telemetry.can_use_pay_as_you_go(&project_key).await?;
        Ok::<_, Box<dyn std::error::Error>>((billing, telemetry))
    };
    assert_eq!(may_use().await?, (PaygVerdict::Marketplace, true));
    assert!(!world.access.are_unpaid(project).await?);

    let steps = [
        ("Suspend", "Suspended", "unpaid", PaygVerdict::None),
        (
            "Reinstate",
            "Subscribed",
            "active",
            PaygVerdict::Marketplace,
        ),
        ("Unsubscribe", "Unsubscribed", "canceled", PaygVerdict::None),
    ];
    let mut told = Vec::new();
    for (action, state, status, verdict) in steps {
        // Each is delivered twice, and changes something once.
        for _ in 0..2 {
            assert_eq!(world.azure_says(action, state).await?, received());
        }
        let allowed = verdict != PaygVerdict::None;
        assert_eq!(may_use().await?, (verdict, allowed), "{action}");
        assert_eq!(
            world.access.are_unpaid(project).await?,
            !allowed,
            "{action}"
        );
        told.push(format!(
            "*Project Plan Changed:*\n*Project Name:* Acme\n*Project ID:* {project}\n*Plan:* Growth\n*Subscription Status:* {status}"
        ));
    }
    told.sort();
    assert_eq!(world.slack.slack_texts(3).await, told);
    Ok(())
}

/// Has `body` decide on every update of a row of `table`, until [`let_update`].
async fn before_update(pool: &PgPool, table: &str, body: &str) -> TestResult {
    for sql in [
        format!(
            "CREATE FUNCTION decide() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN {body} END $$"
        ),
        format!(
            r#"CREATE TRIGGER decide BEFORE UPDATE ON "{table}"
               FOR EACH ROW EXECUTE FUNCTION decide()"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    }
    Ok(())
}

async fn let_update(pool: &PgPool) -> TestResult {
    let drop = "DROP FUNCTION decide() CASCADE";
    sqlx::query(drop).execute(pool).await?;
    Ok(())
}

/// A purchase and the project it pays for take a new status together or not at all (#17593).
/// While the project cannot be written, its purchase keeps its status too: Microsoft is asked to
/// call again, and that call changes both. A purchase that is gone by the time it is written
/// changes no project. And the checks of a project that is paid for again are due at once.
#[tokio::test]
async fn a_purchase_and_its_project_change_together_or_not_at_all() -> TestResult {
    let (_db, world) = ou_testkit::or_skip!(world().await?);
    let pool = &world.pool;
    let project = project(pool, "Azure").await?;
    let id = seed(pool, Seed::azure(Some(project))).await?;
    let checks = PutOffChecks::of(pool, project).await?;
    world.entra_answers_a_token();
    let statuses = || async {
        let purchase = purchase(pool, id).await?.status;
        let project = project_status(pool, project).await?.unwrap_or_default();
        Ok::<_, Box<dyn std::error::Error>>((purchase, project))
    };
    let are = |purchase: &str, project: &str| (purchase.to_string(), project.to_string());
    let again = json!({ "message": "Please retry." }).to_string();

    let mut before = are("Active", "active");
    for (action, state, after, checked) in [
        (
            "Suspend",
            "Suspended",
            are("Suspended", "unpaid"),
            [(false, false); 2],
        ),
        (
            "Reinstate",
            "Subscribed",
            are("Active", "active"),
            SERVED_AGAIN,
        ),
        (
            "Unsubscribe",
            "Unsubscribed",
            are("Cancelled", "canceled"),
            SERVED_AGAIN,
        ),
    ] {
        before_update(pool, "Project", "RAISE EXCEPTION 'not now';").await?;
        let answered = world.azure_says(action, state).await?;
        assert_eq!(answered, (StatusCode::SERVICE_UNAVAILABLE, again.clone()));
        assert_eq!(statuses().await?, before, "{action}, the project refused");
        let_update(pool).await?;

        before_update(pool, "MarketplaceSubscription", "RETURN NULL;").await?;
        assert_eq!(world.azure_says(action, state).await?, received());
        assert_eq!(statuses().await?, before, "{action}, the purchase gone");
        let_update(pool).await?;

        assert_eq!(world.azure_says(action, state).await?, received());
        assert_eq!(statuses().await?, after, "{action}");
        let cache = world.cache.as_ref();
        assert_eq!(checks.due_and_told(pool, cache).await?, checked, "{action}");
        before = after;
    }
    assert_eq!(world.slack.slack_texts(3).await.len(), 3);
    Ok(())
}

/// A call Microsoft's API does not stand by is delivered again, and so is one it could not be
/// asked about; a subscription Microsoft does not have is logged and acknowledged; what is not
/// a webhook call, or not signed for the offer, is refused.
#[tokio::test]
async fn a_microsoft_call_is_acted_on_only_as_microsoft_has_it() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let id = seed(pool, Seed::azure(Some(project(pool, "Azure").await?))).await?;
    world.entra_answers_a_token();
    let suspend =
        json!({ "id": "op-1", "subscriptionId": AZURE_SUBSCRIPTION, "action": "Suspend" });

    world.microsoft.answer_json(
        200,
        json!({ "action": "Unsubscribe", "status": "Succeeded" }),
    );
    assert_eq!(
        said(world.azure_webhook(suspend.clone()).await?),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "message": "Please retry." }).to_string()
        )
    );
    world.microsoft.answer(503, "Service Unavailable");
    assert_eq!(
        world.azure_webhook(suspend.clone()).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    world
        .microsoft
        .answer_json(200, json!({ "action": "", "status": "Succeeded" }));
    world
        .microsoft
        .answer_json(404, json!({ "error": "Subscription not found" }));
    assert_eq!(
        said(world.azure_webhook(suspend.clone()).await?),
        received()
    );
    assert_eq!(purchase(pool, id).await?.status, "Active");

    world.microsoft.clear();
    for body in [
        json!({ "subscriptionId": AZURE_SUBSCRIPTION, "action": "Suspend" }),
        json!({ "id": "op-1", "subscriptionId": AZURE_SUBSCRIPTION, "action": "" }),
        json!(["op-1"]),
    ] {
        assert_eq!(
            said(world.azure_webhook(body).await?),
            (
                StatusCode::BAD_REQUEST,
                json!({ "message": "Not a Microsoft Marketplace webhook." }).to_string()
            )
        );
    }
    assert_eq!(
        said(
            world
                .post(
                    "/marketplace/azure/webhook",
                    &[("authorization", "Bearer guessed")],
                    suspend.to_string().as_bytes()
                )
                .await?
        ),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": "Not authorized." }).to_string()
        )
    );
    assert!(world.microsoft.seen().is_empty());
    Ok(())
}

/// Microsoft's operation, as its API answers it: its ID under Microsoft's own padded key or
/// none, a quantity only when it is one.
#[tokio::test]
async fn an_operation_is_read_as_microsoft_writes_it() -> TestResult {
    let microsoft = FakeMarketplace::default();
    let entra = FakeMarketplace::default();
    let api = AzureSaasApi::new(
        marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
        "tenant-of-the-offer",
        "fulfillment-app",
        "secret",
    )
    .with_origins(&microsoft.serve().await?, &entra.serve().await?);
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token", "expires_in": 3599 }),
    );
    for (answer, read) in [
        (
            json!({ "id  ": "op-padded", "subscriptionId": "sub-of-the-operation", "action": "ChangeQuantity", "status": "InProgress", "planId": "p", "quantity": "7" }),
            AzureOperation {
                id: "op-padded".to_string(),
                subscription_id: "sub-of-the-operation".to_string(),
                action: "ChangeQuantity".to_string(),
                status: "InProgress".to_string(),
                plan_id: Some("p".to_string()),
                quantity: Some(7.0),
            },
        ),
        (
            json!({ "id": 42, "quantity": 0 }),
            AzureOperation {
                id: "42".to_string(),
                subscription_id: "sub-1".to_string(),
                action: String::new(),
                status: String::new(),
                plan_id: None,
                quantity: None,
            },
        ),
        (
            json!({ "quantity": "many" }),
            AzureOperation {
                id: "op-1".to_string(),
                subscription_id: "sub-1".to_string(),
                action: String::new(),
                status: String::new(),
                plan_id: None,
                quantity: None,
            },
        ),
    ] {
        microsoft.answer_json(200, answer);
        assert_eq!(api.get_operation("sub-1", "op-1").await?, Some(read));
    }
    microsoft.answer_json(404, json!({}));
    assert_eq!(api.get_operation("sub-1", "op-1").await?, None);
    microsoft.answer_json(400, json!({ "error": "bad request" }));
    assert!(api.get_operation("sub-1", "op-1").await.is_err());
    microsoft.answer_json(409, json!({ "error": "conflict" }));
    assert!(api
        .update_operation("sub/1", "op 1", "Failure")
        .await
        .is_err());
    assert_eq!(
        microsoft.last().map(|seen| (seen.uri.clone(), seen.json())),
        Some((
            "/api/saas/subscriptions/sub%2F1/operations/op%201?api-version=2018-08-31".to_string(),
            json!({ "status": "Failure" })
        ))
    );
    Ok(())
}

// ============================================================================
// Google Cloud Marketplace
// ============================================================================

/// A new order is approved for a buyer who has signed up and linked a project, and recorded
/// with the entitlement Google has; anyone else's order waits for the purchase page, Pending.
#[tokio::test]
async fn a_google_order_is_approved_for_a_buyer_who_set_up_a_purchase() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    world.google_answers_a_token();

    // Nobody has signed up with the account: recorded Pending, nothing approved.
    world.google.answer_json(
        200,
        entitlement(
            "ent-new",
            "ENTITLEMENT_ACTIVATION_REQUESTED",
            "oneuptime-cloud",
            None,
        ),
    );
    assert_eq!(
        said(
            world
                .google_push(google_event(
                    "ENTITLEMENT_CREATION_REQUESTED",
                    Some("ent-new")
                ))
                .await?
        ),
        received()
    );
    assert_eq!(
        google_paths(&world.google.seen()),
        ["GET /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-new"]
    );
    let (id, waiting) = purchase_known_as(pool, "GoogleCloud", GOOGLE_ACCOUNT)
        .await?
        .ok_or("recorded")?;
    assert_eq!(
        (
            waiting.status.as_str(),
            waiting.entitlement.as_deref(),
            waiting.usage_reporting_id.as_deref()
        ),
        ("Pending", Some("ent-new"), Some(GOOGLE_CONSUMER))
    );

    // The buyer has set up a purchase: the new order is approved, and bills the project.
    let project = project(pool, "GoogleCloud").await?;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET "projectId" = $2, "status" = 'Active', "externalEntitlementId" = 'ent-old' WHERE "_id" = $1"#)
        .bind(id)
        .bind(project)
        .execute(pool)
        .await?;
    world.google.clear();
    world.google.answer_json(
        200,
        entitlement(
            "ent-second",
            "ENTITLEMENT_ACTIVATION_REQUESTED",
            GOOGLE_SERVICE,
            None,
        ),
    );
    world.google.answer_json(200, json!({}));
    assert_eq!(
        said(
            world
                .google_push(google_event(
                    "ENTITLEMENT_CREATION_REQUESTED",
                    Some("ent-second")
                ))
                .await?
        ),
        received()
    );
    assert_eq!(
        google_paths(&world.google.seen()),
        [
            "GET /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-second",
            "POST /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-second:approve",
        ]
    );
    let approved = purchase(pool, id).await?;
    assert_eq!(
        (
            approved.status.as_str(),
            approved.entitlement.as_deref(),
            approved.external_state.as_deref()
        ),
        ("Active", Some("ent-second"), Some("ENTITLEMENT_ACTIVE"))
    );
    Ok(())
}

/// A plan change is approved as asked; an order of the provider's other product on the same
/// account - OneUptime Enterprise's Kubernetes app - is left alone; an old order of the account
/// that moved leaves the order in force billing.
#[tokio::test]
async fn a_google_plan_change_is_approved_and_the_other_product_left_alone() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "GoogleCloud").await?;
    let id = seed(pool, Seed::google(Some(project))).await?;
    world.google_answers_a_token();

    world.google.answer_json(
        200,
        entitlement(
            "ent-1",
            "ENTITLEMENT_PENDING_PLAN_CHANGE_APPROVAL",
            "oneuptime-cloud",
            Some("annual"),
        ),
    );
    world.google.answer_json(200, json!({}));
    assert_eq!(
        said(
            world
                .google_push(google_event(
                    "ENTITLEMENT_PLAN_CHANGE_REQUESTED",
                    Some("ent-1")
                ))
                .await?
        ),
        received()
    );
    let seen = world.google.seen();
    assert_eq!(
        google_paths(&seen),
        [
            "GET /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-1",
            "POST /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-1:approvePlanChange",
        ]
    );
    assert_eq!(
        seen.last().map(Seen::json),
        Some(json!({ "pendingPlanName": "annual" }))
    );
    assert_eq!(purchase(pool, id).await?.status, "Active");

    // The Kubernetes app's order, cancelled: not this product's to end or bill.
    world.google.clear();
    world.google.answer_json(
        200,
        entitlement(
            "ent-1",
            "ENTITLEMENT_CANCELLED",
            "oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog",
            None,
        ),
    );
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_CANCELLED", Some("ent-1")))
                .await?
        ),
        received()
    );
    assert_eq!(world.google.seen().len(), 1);
    assert_eq!(purchase(pool, id).await?.status, "Active");

    // An old order of the account, cancelled: the order in force bills on.
    world.google.answer_json(
        200,
        entitlement("ent-old", "ENTITLEMENT_CANCELLED", "oneuptime-cloud", None),
    );
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_CANCELLED", Some("ent-old")))
                .await?
        ),
        received()
    );
    let unchanged = purchase(pool, id).await?;
    assert_eq!(
        (unchanged.status.as_str(), unchanged.entitlement.as_deref()),
        ("Active", Some("ent-1"))
    );
    assert!(reports(pool, id).await?.is_empty());

    // A plan change already approved meanwhile: nothing more to approve.
    world.google.clear();
    world.google.answer_json(
        200,
        entitlement(
            "ent-1",
            "ENTITLEMENT_PENDING_PLAN_CHANGE",
            "oneuptime-cloud",
            Some("annual"),
        ),
    );
    assert_eq!(
        said(
            world
                .google_push(google_event(
                    "ENTITLEMENT_PLAN_CHANGE_REQUESTED",
                    Some("ent-1")
                ))
                .await?
        ),
        received()
    );
    assert_eq!(world.google.seen().len(), 1);
    Ok(())
}

/// A cancelled order, a deleted order and a deleted account end the purchase, billing what it
/// used since the last hourly report first; the project and its data are left alone.
#[tokio::test]
async fn an_ending_on_google_cloud_bills_its_last_usage_first() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "GoogleCloud").await?;
    let id = seed(pool, Seed::google(Some(project))).await?;
    world.google_answers_a_token();
    world.google.answer_json(
        200,
        entitlement("ent-1", "ENTITLEMENT_CANCELLED", "oneuptime-cloud", None),
    );
    world.google.answer_json(200, json!({}));
    world.google.answer_json(200, json!({}));
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_CANCELLED", Some("ent-1")))
                .await?
        ),
        received()
    );
    let seen = world.google.seen();
    assert_eq!(
        google_paths(&seen),
        [
            "GET /procurement/v1/providers/oneuptime-marketplace/entitlements/ent-1".to_string(),
            format!("POST /control/v1/services/{GOOGLE_SERVICE}:check"),
            format!("POST /control/v1/services/{GOOGLE_SERVICE}:report"),
        ]
    );
    let report = seen.last().map(Seen::json).unwrap_or_default();
    assert_eq!(
        (
            &report["operations"][0]["consumerId"],
            &report["operations"][0]["metricValueSets"][0]["metricValues"][0]["int64Value"],
        ),
        (&json!(GOOGLE_CONSUMER), &json!("123"))
    );
    let finals = reports(pool, id).await?;
    assert_eq!(
        finals
            .iter()
            .map(|(quantity, status, is_final, _)| (*quantity, status.as_str(), is_final.clone()))
            .collect::<Vec<_>>(),
        [(123, "Reported", json!(true))]
    );
    let ended = purchase(pool, id).await?;
    assert_eq!(
        (ended.status.as_str(), ended.external_state.as_deref()),
        ("Cancelled", Some("ENTITLEMENT_CANCELLED"))
    );
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("canceled")
    );
    let kept: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    assert_eq!(kept, 1);

    // The order deleted: Google no longer has it, and the purchase it billed ends.
    let deleted = seed(
        pool,
        Seed {
            external_id: "E-DELETED-ORDER",
            entitlement: Some("ent-deleted"),
            ..Seed::google(None)
        },
    )
    .await?;
    world.google.clear();
    // Delivered twice, and once for an order nobody bought here.
    for entitlement_id in ["ent-deleted", "ent-deleted", "ent-nobody-bought"] {
        world.google.answer_json(
            404,
            json!({ "error": { "code": 404, "status": "NOT_FOUND" } }),
        );
        assert_eq!(
            said(
                world
                    .google_push(google_event("ENTITLEMENT_DELETED", Some(entitlement_id)))
                    .await?
            ),
            received()
        );
    }
    let gone = purchase(pool, deleted).await?;
    assert_eq!(
        (gone.status.as_str(), gone.external_state.as_deref()),
        ("Cancelled", Some("ENTITLEMENT_DELETED"))
    );

    // The account deleted, of a purchase still pending, and of none at all.
    let account = seed(
        pool,
        Seed {
            external_id: "E-DELETED-ACCOUNT",
            ..Seed::google(None)
        },
    )
    .await?;
    world.google.clear();
    for account_id in ["E-DELETED-ACCOUNT", "E-NEVER-SIGNED-UP"] {
        let event = json!({
            "eventId": "ev-account",
            "eventType": "ACCOUNT_DELETED",
            "providerId": "oneuptime-marketplace",
            "account": { "id": account_id, "updateTime": "2026-12-18T10:00:00Z" },
        });
        assert_eq!(said(world.google_push(event).await?), received());
    }
    assert!(world.google.seen().is_empty());
    let account_gone = purchase(pool, account).await?;
    assert_eq!(
        (
            account_gone.status.as_str(),
            account_gone.external_state.as_deref()
        ),
        ("Cancelled", Some("ACCOUNT_DELETED"))
    );
    assert_eq!(
        purchase_known_as(pool, "GoogleCloud", "E-NEVER-SIGNED-UP").await?,
        None
    );
    Ok(())
}

/// What needs nothing - an account made active, a message about no entitlement - is
/// acknowledged without asking Google; a Procurement API that cannot be asked has the message
/// delivered again; what is not a push, or not signed for the subscription, is refused.
#[tokio::test]
async fn what_google_sends_that_needs_nothing_is_acknowledged() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    for event in [
        json!({ "eventId": "ev-1", "eventType": "ACCOUNT_ACTIVE", "providerId": "oneuptime-marketplace", "account": { "id": GOOGLE_ACCOUNT } }),
        json!({ "eventId": "ev-2", "eventType": "ACCOUNT_DELETED", "providerId": "oneuptime-marketplace" }),
        google_event("ENTITLEMENT_ACTIVE", None),
        json!({ "eventId": "ev-3", "eventType": "ENTITLEMENT_ACTIVE", "entitlement": { "id": "ent-1" }, "providerId": "another-provider" }),
    ] {
        assert_eq!(said(world.google_push(event).await?), received());
    }
    assert!(world.google.seen().is_empty());

    world.google_answers_a_token();
    world
        .google
        .answer_json(503, json!({ "error": { "status": "UNAVAILABLE" } }));
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_ACTIVE", Some("ent-1")))
                .await?
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "message": "Please retry." }).to_string()
        )
    );
    // An entitlement ID Google could not have given is never put into a path: acknowledged.
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_ACTIVE", Some("../accounts/x")))
                .await?
        ),
        received()
    );
    assert_eq!(world.google.seen().len(), 2);
    assert_eq!(
        world
            .post(
                "/marketplace/google-cloud/events",
                &[("authorization", PUSH_BEARER)],
                b"{\"message\":{}}"
            )
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    for unsigned in [&[("authorization", "Bearer guessed")][..], &[][..]] {
        assert_eq!(
            said(
                world
                    .post("/marketplace/google-cloud/events", unsigned, b"{}")
                    .await?
            ),
            (
                StatusCode::UNAUTHORIZED,
                json!({ "message": "Not authorized." }).to_string()
            )
        );
    }
    Ok(())
}

/// A cancelled Google Cloud purchase whose buyer subscribes again moves back to Active with
/// `usageReportedUntil` advanced to now and `unreportedUsageInUSD` cleared, so the next hourly
/// usage report never bills across the cancelled gap (#16295); a routine notification on an
/// already-Active purchase leaves its usage cursor alone.
#[tokio::test]
async fn a_google_resubscription_after_cancellation_resets_usage_reported_until() -> TestResult {
    let Some((_db, world)) = world().await? else {
        return Ok(());
    };
    let pool = &world.pool;
    let project = project(pool, "GoogleCloud").await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderSubscriptionStatus" = 'canceled',
               "paymentProviderMeteredSubscriptionStatus" = 'canceled'
           WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    let id = seed(
        pool,
        Seed {
            status: "Cancelled",
            entitlement: Some("ent-old-cancelled"),
            ..Seed::google(Some(project))
        },
    )
    .await?;
    let stale_until = Utc::now() - ChronoDuration::days(22);
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET "usageReportedUntil" = $2, "unreportedUsageInUSD" = 0.003542
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(stale_until)
    .execute(pool)
    .await?;

    world.google_answers_a_token();
    world.google.answer_json(
        200,
        entitlement(
            "ent-resubscribed",
            "ENTITLEMENT_ACTIVATION_REQUESTED",
            GOOGLE_SERVICE,
            None,
        ),
    );
    world.google.answer_json(200, json!({}));
    let before_reactivation = Utc::now() - ChronoDuration::seconds(2);
    assert_eq!(
        said(
            world
                .google_push(google_event(
                    "ENTITLEMENT_CREATION_REQUESTED",
                    Some("ent-resubscribed"),
                ))
                .await?
        ),
        received()
    );
    let reactivated = purchase(pool, id).await?;
    assert_eq!(
        (
            reactivated.status.as_str(),
            reactivated.entitlement.as_deref(),
            reactivated.external_state.as_deref(),
        ),
        (
            "Active",
            Some("ent-resubscribed"),
            Some("ENTITLEMENT_ACTIVE")
        )
    );
    assert!(
        reactivated
            .usage_reported_until
            .is_some_and(|at| at >= before_reactivation),
        "reactivation should move usageReportedUntil to now, not keep {stale_until}: {reactivated:?}"
    );
    assert_eq!(reactivated.unreported_usage_in_usd, 0.0);
    assert_eq!(
        project_status(pool, project).await?.as_deref(),
        Some("active")
    );

    // A follow-up notification on an already-Active purchase must keep usageReportedUntil and
    // carried cents intact.
    let active_cursor = Utc::now() - ChronoDuration::minutes(20);
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET "usageReportedUntil" = $2, "unreportedUsageInUSD" = 0.0042
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(active_cursor)
    .execute(pool)
    .await?;
    world.google.clear();
    world.google.answer_json(
        200,
        entitlement(
            "ent-resubscribed",
            "ENTITLEMENT_ACTIVE",
            GOOGLE_SERVICE,
            None,
        ),
    );
    assert_eq!(
        said(
            world
                .google_push(google_event("ENTITLEMENT_ACTIVE", Some("ent-resubscribed")))
                .await?
        ),
        received()
    );
    let still_active = purchase(pool, id).await?;
    assert_eq!(
        still_active.usage_reported_until.map(|at| at.timestamp()),
        Some(active_cursor.timestamp())
    );
    assert!((still_active.unreported_usage_in_usd - 0.0042).abs() < 1e-6);
    Ok(())
}
