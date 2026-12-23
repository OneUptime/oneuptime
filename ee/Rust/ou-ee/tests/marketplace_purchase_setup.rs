//! Setting up a OneUptime Cloud purchase from a marketplace (#14755), as the buyer's browser
//! does it, on a live PostgreSQL, with stand-ins for Microsoft Entra and Marketplace, AWS
//! Marketplace, Google's token endpoint and Procurement API, and Stripe: the purchase is
//! recorded with what the marketplace says of it (`AzureMarketplaceInbound.resolveLandingToken`,
//! `MarketplacePurchases.recordPurchase`), the purchase page shows it with the buyer's projects
//! and the plans (`MarketplacePurchaseClaim.getDetails`), and completing it activates it on its
//! marketplace before anything is linked, links it with what the marketplace answered and
//! moves the project's billing over, ending its card subscriptions with a final invoice
//! (`MarketplacePurchaseClaim.complete`, `MarketplacePurchases.linkToProject`,
//! `ProjectService.moveBillingToMarketplace`).

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/stripe.rs"]
#[allow(dead_code)]
mod stripe;

use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_marketplace::FakeMarketplace;
use google_service_account::service_account_key;
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::EnvSource;
use ou_ee::billing::StripeBillingProvider;
use ou_ee::cloud_marketplace_adapters::{
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    GoogleCloudMarketplaceAdapter, MarketplacePurchaseFacts, PurchaseStatus,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureSaasApi};
use ou_ee::marketplace::{
    build_pg_cloud_marketplace_api_router, CloudMarketplaceKind, PgCloudMarketplaceState,
    PgMarketplaceStore, ResolvedMarketplacePurchase, MARKETPLACE_CLAIM_COOKIE,
    MARKETPLACE_PURCHASE_PENDING_COOKIE,
};
use ou_ee::marketplace_api::{
    marketplace_http_client, GoogleCloudEndpoints, GoogleCloudMarketplaceApi,
    GoogleServiceAccountKey, MARKETPLACE_HTTP_TIMEOUT,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use stripe::{refusal, reply, MockStripe};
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
    stripe: MockStripe,
}

/// A server selling through Microsoft, AWS and Google Cloud, and the buyer: signed in, the
/// owner of "Acme Production", which is paid by card.
struct World {
    pool: PgPool,
    store: PgMarketplaceStore,
    app: Router,
    ids: Identities,
    fakes: Fakes,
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
    let store = PgMarketplaceStore::new(pool.clone());
    let ids = Identities::new();
    let fakes = Fakes::default();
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
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId",
               "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
           VALUES ($1, 1, 'Acme Production', 'acme-production', 'plan_growth', 'sub_flat',
                   'sub_metered', 'active', 'active')"#,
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
    state.stripe = Some(Arc::new(
        StripeBillingProvider::new("sk_test_marketplace", Some(fakes.stripe.serve().await?))?
            .with_retry_scale_ms(1),
    ));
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
    fakes.stripe.on(
        "DELETE /subscriptions/sub_flat",
        vec![reply(
            200,
            json!({ "id": "sub_flat", "status": "canceled" }),
        )],
    );
    fakes.stripe.on(
        "DELETE /subscriptions/sub_metered",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "No such subscription: 'sub_metered'",
        )],
    );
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
        .is_some_and(|set| set.contains("Max-Age=0")));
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
    // Both card subscriptions ended now, each settled on one final invoice.
    let cancelled: Vec<(String, String)> = fakes
        .stripe
        .calls()
        .iter()
        .map(|call| (call.route(), call.query.clone()))
        .collect();
    assert_eq!(
        cancelled,
        vec![
            (
                "DELETE /subscriptions/sub_flat".to_string(),
                "invoice_now=true&prorate=true".to_string()
            ),
            (
                "DELETE /subscriptions/sub_metered".to_string(),
                "invoice_now=true&prorate=true".to_string()
            ),
        ]
    );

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
    assert!(world.fakes.stripe.calls().is_empty());
    assert_eq!(world.billing_of(world.project_id).await?.0, None);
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
    assert!(world.fakes.stripe.calls().is_empty());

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
        refused("This purchase is already set up for a project you are not a member of. Ask that project's owner to invite you.")
    );
    Ok(())
}

/// An AWS purchase whose agreement is active moves the buyer's project over even when Stripe
/// will not end its card subscriptions, or cannot be asked: the marketplace bills it from now,
/// and what is left of the card is logged for follow-up.
#[tokio::test]
async fn an_aws_purchase_moves_its_project_over_whatever_stripe_answers() -> TestResult {
    let Some((_db, world)) = spawn_with(|state| state.stripe = None).await? else {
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
    let (status, answer) = world
        .complete(claim, json!({ "projectId": world.project_id.to_string() }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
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
    Ok(())
}

/// Stripe refusing to end a card subscription does not undo the move.
#[tokio::test]
async fn a_card_subscription_stripe_will_not_end_is_left_to_follow_up() -> TestResult {
    let Some((_db, world)) = spawn().await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Aws,
            ResolvedMarketplacePurchase {
                external_subscription_id: "arn:aws:license-manager::111122223333:license:l-2"
                    .to_string(),
                facts: MarketplacePurchaseFacts {
                    external_entitlement_id: Some("agmt-2".to_string()),
                    ..MarketplacePurchaseFacts::default()
                },
                status: None,
            },
        )
        .await?;
    world
        .fakes
        .aws
        .answer_json(200, json!({ "agreementId": "agmt-2", "status": "ACTIVE" }));
    world.fakes.stripe.on(
        "DELETE /subscriptions/sub_flat",
        vec![refusal(500, "api_error", None, "Stripe is down")],
    );
    let (status, answer) = world
        .complete(claim, json!({ "projectId": world.project_id.to_string() }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        world.billing_of(world.project_id).await?.0.as_deref(),
        Some("AWS")
    );
    assert_eq!(
        world.fakes.stripe.routes(),
        vec![
            "DELETE /subscriptions/sub_flat",
            "DELETE /subscriptions/sub_metered"
        ]
    );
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

/// A completion that cannot take the purchase's lock - Valkey is not reached - does nothing:
/// the marketplace is not asked and nothing is linked, and the buyer can try again.
#[tokio::test]
async fn a_completion_that_cannot_be_locked_does_nothing() -> TestResult {
    use fred::interfaces::ClientLike;
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    client.quit().await?;
    let unreachable = Arc::new(Semaphore::new(client));
    let Some((_db, world)) = spawn_with(move |state| state.semaphore = unreachable).await? else {
        return Ok(());
    };
    let claim = world
        .claim(
            CloudMarketplaceKind::Azure,
            ResolvedMarketplacePurchase::new("az-unlocked"),
        )
        .await?;
    let choice = json!({ "projectId": world.project_id.to_string() });
    let (status, body) = world.complete(claim, choice).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(world.fakes.azure.seen().is_empty());
    let purchase = world.purchase("Azure", "az-unlocked").await?;
    assert_eq!(
        (purchase.status.as_str(), purchase.project_id),
        ("Pending", None)
    );
    Ok(())
}

/// A5-T5-01 (#16860): arrival redirects emit the HttpOnly `/api/marketplace` claim cookie AND
/// the `/dashboard` pending-purchase marker cookie with `Max-Age=86400` and conditional `Secure`,
/// and both `/complete` and `/dismiss` clear both cookies on their matching paths.
#[tokio::test]
async fn a5_t5_01_claim_and_pending_cookies_are_scoped_and_cleared_with_conditional_secure(
) -> TestResult {
    assert_eq!(MARKETPLACE_CLAIM_COOKIE, "oneuptime-marketplace-purchase");
    assert_eq!(
        MARKETPLACE_PURCHASE_PENDING_COOKIE,
        "oneuptime-marketplace-purchase-pending"
    );

    let set_cookies_of = |headers: &HeaderMap| -> Vec<String> {
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect()
    };

    // 1. HTTPS origin + unsigned-in Azure buyer with Microsoft Sign-In configured:
    //    redirects to /identity/microsoft/sign-in and sets BOTH Secure cookies.
    let Some((_db_https, world_https)) = spawn_with(|state| {
        state.public_origin = "https://oneuptime.test".to_string();
        state.microsoft_sign_in_configured = true;
    })
    .await?
    else {
        return Ok(());
    };
    world_https
        .fakes
        .entra
        .answer_json(200, json!({ "access_token": "tok-https" }));
    world_https
        .fakes
        .azure
        .answer_json(200, resolved("PendingFulfillmentStart"));
    let (status, headers, _) = world_https
        .send(
            "GET",
            "/marketplace/azure/landing?token=az-https",
            &[],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/identity/microsoft/sign-in")
    );
    let cookies = set_cookies_of(&headers);
    assert_eq!(
        cookies.len(),
        2,
        "expected both claim and pending cookies: {cookies:?}"
    );
    assert!(cookies[0].starts_with("oneuptime-marketplace-purchase="));
    assert!(cookies[0].contains("Path=/api/marketplace"));
    assert!(cookies[0].contains("Max-Age=86400"));
    assert!(cookies[0].contains("HttpOnly"));
    assert!(cookies[0].contains("SameSite=Lax"));
    assert!(cookies[0].contains("; Secure"));
    assert_eq!(
        cookies[1],
        "oneuptime-marketplace-purchase-pending=1; Path=/dashboard; Max-Age=86400; SameSite=Lax; Secure"
    );

    // Dismiss clears BOTH cookies on their respective paths with Secure.
    let claim_hdr = cookie_of(&headers).ok_or("missing claim cookie")?;
    let (dismiss_status, dismiss_headers, _) = world_https
        .send("POST", "/marketplace/purchase/dismiss", &[claim_hdr], None)
        .await?;
    assert_eq!(dismiss_status, StatusCode::OK);
    let cleared = set_cookies_of(&dismiss_headers);
    assert_eq!(
        cleared,
        vec![
            "oneuptime-marketplace-purchase=; Path=/api/marketplace; Max-Age=0; HttpOnly; SameSite=Lax; Secure",
            "oneuptime-marketplace-purchase-pending=; Path=/dashboard; Max-Age=0; SameSite=Lax; Secure",
        ]
    );

    // 2. Plain HTTP origin (no TLS): Secure is omitted unless X-Forwarded-Proto reports https.
    let Some((_db_http, world_http)) = spawn_with(|state| {
        state.public_origin = "http://localhost:3000".to_string();
        state.microsoft_sign_in_configured = false;
    })
    .await?
    else {
        return Ok(());
    };
    world_http
        .fakes
        .entra
        .answer_json(200, json!({ "access_token": "tok-http-1" }));
    world_http
        .fakes
        .azure
        .answer_json(200, resolved("PendingFulfillmentStart"));
    let (st_plain, hdrs_plain, _) = world_http
        .send("GET", "/marketplace/azure/landing?token=az-http", &[], None)
        .await?;
    assert_eq!(st_plain, StatusCode::SEE_OTHER);
    let plain_cookies = set_cookies_of(&hdrs_plain);
    assert_eq!(plain_cookies.len(), 2);
    assert!(!plain_cookies[0].contains("Secure"), "{plain_cookies:?}");
    assert_eq!(
        plain_cookies[1],
        "oneuptime-marketplace-purchase-pending=1; Path=/dashboard; Max-Age=86400; SameSite=Lax"
    );

    // Same HTTP origin behind a TLS-terminating proxy (`X-Forwarded-Proto: https, http`) sets Secure.
    world_http
        .fakes
        .entra
        .answer_json(200, json!({ "access_token": "tok-http-2" }));
    world_http
        .fakes
        .azure
        .answer_json(200, resolved("PendingFulfillmentStart"));
    let (st_fwd, hdrs_fwd, _) = world_http
        .send(
            "GET",
            "/marketplace/azure/landing?token=az-fwd",
            &[("x-forwarded-proto", "https, http")],
            None,
        )
        .await?;
    assert_eq!(st_fwd, StatusCode::SEE_OTHER);
    let fwd_cookies = set_cookies_of(&hdrs_fwd);
    assert_eq!(fwd_cookies.len(), 2);
    assert!(fwd_cookies[0].contains("; Secure"), "{fwd_cookies:?}");
    assert!(fwd_cookies[1].contains("; Secure"), "{fwd_cookies:?}");

    // Completing on plain HTTP clears BOTH cookies without Secure.
    world_http
        .fakes
        .entra
        .answer_json(200, json!({ "access_token": "tok-http-3" }));
    let mut waiting = resolved("PendingFulfillmentStart")["subscription"].clone();
    waiting["planId"] = json!("pay-as-you-go");
    waiting["offerId"] = json!("oneuptime-cloud");
    waiting["quantity"] = json!(3);
    world_http.fakes.azure.answer_json(200, waiting);
    world_http.fakes.azure.answer_json(200, json!({}));
    let claim_http = cookie_of(&hdrs_fwd).ok_or("missing http claim cookie")?;
    let (comp_status, comp_headers, _) = world_http
        .send(
            "POST",
            "/marketplace/purchase/complete",
            &[world_http.buyer, claim_http],
            Some(json!({ "projectId": world_http.project_id.to_string() })),
        )
        .await?;
    assert_eq!(comp_status, StatusCode::OK);
    let comp_cleared = set_cookies_of(&comp_headers);
    assert_eq!(
        comp_cleared,
        vec![
            "oneuptime-marketplace-purchase=; Path=/api/marketplace; Max-Age=0; HttpOnly; SameSite=Lax",
            "oneuptime-marketplace-purchase-pending=; Path=/dashboard; Max-Age=0; SameSite=Lax",
        ]
    );
    Ok(())
}
