//! The Custom Domains pages' routes (#14833): Check now, Order SSL and Reissue SSL go through
//! the path the certificate jobs' orders do, for whoever may edit the domain, and answer what
//! the Dashboard reads.

use crate::world::{
    certificate_of, micros, store_certificate, targets, token, FakeCa, Flags, Keeping, TestResult,
    World, SECRET, TARGET,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::custom_domain_certificates::domains::{verification_url, CnameTargets};
use ou_domain_core::custom_domain_certificates::jobs::CertificateStep;
use ou_domain_core::custom_domain_certificates::on_demand::{
    order_on_demand, order_once_cname_is_verified,
};
use ou_domain_core::custom_domain_certificates::orders::{
    failures_of, window_index, CertificateOrderError, CertificateOrderFailureCause,
    CertificateOrderReason, ALLOWANCE_NAMESPACE, FAILURE_NAMESPACE, ON_DEMAND_NAMESPACE,
    ON_DEMAND_SHARE, SHARE_NAMESPACE,
};
use ou_domain_core::custom_domain_certificates::reach::{DnsLookup, DomainReach};
use ou_domain_core::custom_domain_certificates::readiness::{
    CustomDomainServerReadiness, PortCheck,
};
use ou_domain_core::custom_domain_certificates::CustomDomainServices;
use ou_domain_core::custom_domains::{CustomDomainCertificateStatus, DnsLookupAnswer};
use ou_domain_core::files_settings::{
    CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE, DOMAIN_NOT_CHANGEABLE_MESSAGE,
};
use ou_domain_core::state::CustomDomainKind;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const JWT_SECRET: &str = "custom-domain-routes-jwt-secret";

const KINDS: [CustomDomainKind; 3] = [
    CustomDomainKind::StatusPage,
    CustomDomainKind::Dashboard,
    CustomDomainKind::Form,
];

// ---------------------------------------------------------------------------------------
// The routes in front of the world, and who asks them
// ---------------------------------------------------------------------------------------

/// The CNAME target itself: at one address, answering its proof, open on 443.
#[derive(Debug)]
struct ReadyTarget;

#[async_trait]
impl DomainReach for ReadyTarget {
    async fn get(&self, _url: &str, _label: &str) -> Result<u16, String> {
        Ok(200)
    }
}

#[async_trait]
impl DnsLookup for ReadyTarget {
    async fn resolve_cname(&self, _name: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: Vec::new(),
            failure: None,
            error_code: None,
        }
    }

    async fn resolve_addresses(&self, _name: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: vec!["203.0.113.7".to_string()],
            failure: None,
            error_code: None,
        }
    }
}

#[async_trait]
impl PortCheck for ReadyTarget {
    async fn can_connect(&self, _host: &str, _port: u16) -> bool {
        true
    }
}

struct Site {
    world: World,
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
    owner: String,
}

impl Site {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        Self::of(World::new(pool, targets(TARGET)).await?, false)
    }

    fn of(world: World, on_cloud: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
        resolver.add_project(ProjectAuthState {
            project_id: world.project_id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let ready = Arc::new(ReadyTarget);
        let readiness = CustomDomainServerReadiness::new(
            Arc::clone(&ready) as Arc<dyn DomainReach>,
            Arc::clone(&ready) as Arc<dyn DnsLookup>,
            ready,
            Arc::new(|_| "nonce.signature".to_string()),
            false,
        );
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                encryption_secret: SECRET.to_string(),
                billing_enabled: on_cloud,
                ..CoreDomainConfig::default()
            },
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            Arc::new(PgCoreStore::new(world.pool.clone()).with_encryption_secret(SECRET)),
        );
        state.custom_domains = Some(CustomDomainServices {
            certificates: Arc::clone(&world.certs),
            readiness: Arc::new(readiness),
        });
        let app = build_router(Arc::new(state));
        let mut site = Self {
            world,
            app,
            resolver,
            owner: String::new(),
        };
        site.owner = site.sign_in(&[UserPermission::allow("ProjectOwner")])?;
        Ok(site)
    }

    /// Somebody signed in, with these permissions in the project.
    fn sign_in(
        &self,
        permissions: &[UserPermission],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let user = Uuid::new_v4().to_string();
        let project = self.world.project_id.to_string();
        self.resolver.set_user_global_permissions(
            user.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            user.clone(),
            &project,
            UserTenantAccessPermission {
                permissions: permissions.to_vec(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: false,
            exp: Some(4_102_444_800),
        })?)
    }

    /// What `uri` answers whoever holds `token`.
    async fn get_as(
        &self,
        token: Option<&str>,
        uri: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method("GET")
            .uri(uri)
            .header(HEADER_PROJECT_ID, self.world.project_id.to_string());
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let answer = self
            .app
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn get(&self, uri: &str) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.get_as(Some(&self.owner), uri).await
    }
}

fn path(kind: CustomDomainKind, action: &str, id: Uuid) -> String {
    format!("/api{}/{action}/{id}", kind.crud_path())
}

fn message(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or_default()
}

const VERIFIED: Flags = Flags {
    verified: true,
    ordered: false,
    provisioned: false,
    custom: false,
};
const ORDERED: Flags = Flags {
    ordered: true,
    ..VERIFIED
};

fn caa(domain: &str) -> CertificateOrderError {
    CertificateOrderError {
        message: format!(
            "Let's Encrypt refused the certificate for {domain}: CAA record for acme.test prevents issuance."
        ),
        cause: CertificateOrderFailureCause::Caa,
    }
}

async fn reissue_asked_at(
    world: &World,
    kind: CustomDomainKind,
    id: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let (table, _, _) = world.parent(kind);
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "certificateReissueRequestedAt" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(&world.pool)
    .await
}

// ---------------------------------------------------------------------------------------
// Check now
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn check_now_verifies_a_domain_orders_its_certificate_and_says_what_happens_next(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    for (kind, name) in [
        (CustomDomainKind::StatusPage, "status.acme.test"),
        (CustomDomainKind::Dashboard, "board.acme.test"),
        (CustomDomainKind::Form, "form.acme.test"),
    ] {
        let id = world
            .add_domain(kind, name, Flags::default(), Utc::now())
            .await?;
        world.dns.point(name, TARGET);

        let (status, mut answer) = site.get(&path(kind, "check-dns", id)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(answer["records"][0]["checkedAt"].is_string(), "{answer}");
        answer["records"][0]["checkedAt"] = Value::Null;
        assert_eq!(
            answer,
            json!({
                "isVerified": true,
                "records": [{
                    "type": "CNAME",
                    "name": name,
                    "expectedValue": TARGET,
                    "foundValues": [TARGET],
                    "outcome": "Found",
                    "reachedOneUptime": false,
                    "checkedAt": null,
                }],
                "certificate": { "certificateStatus": "Issuing" },
            })
        );
        // Verified and ordered, its certificate kept, and not called served: the provisioning
        // sweep says that once the domain answers over HTTPS with it.
        let row = world.row(kind, id).await?;
        assert!(row.verified && row.ordered && !row.provisioned, "{row:?}");
        assert!(certificate_of(&world.pool, name).await?.is_some());
        assert_eq!(world.ca.ordered().len(), 1, "{kind:?}");

        // Asked again: it has its certificate, and nothing more is ordered.
        let (_, again) = site.get(&path(kind, "check-dns", id)).await?;
        assert_eq!(
            again["certificate"],
            json!({ "certificateStatus": "Issued" })
        );
        let (status, verified) = site.get(&path(kind, "verify-cname", id)).await?;
        assert_eq!(status, StatusCode::OK, "{verified}");
        assert_eq!(verified, json!({ "certificateStatus": "Issued" }));
        assert_eq!(world.ca.ordered().len(), 1, "{kind:?}");
        world.ca.ordered.lock().clear();

        // Once it is served, the sweep says so.
        world.serves(kind, name, id);
        world
            .run(kind, CertificateStep::CheckSslProvisioningStatus)
            .await?;
        assert!(world.row(kind, id).await?.provisioned);
    }
    Ok(())
}

#[tokio::test]
async fn a_domain_whose_dns_provider_hides_its_record_is_verified_by_its_own_address() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    // Behind a proxy: no CNAME to see, and requests for it passed on to this OneUptime.
    let id = world
        .add_domain(kind, "proxied.acme.test", Flags::default(), Utc::now())
        .await?;
    world.reaches(kind, "proxied.acme.test", id);
    let (status, answer) = site.get(&path(kind, "check-dns", id)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isVerified"], json!(true));
    assert_eq!(answer["records"][0]["outcome"], json!("Found"));
    assert_eq!(answer["records"][0]["reachedOneUptime"], json!(true));
    assert_eq!(
        world.reach.asked(),
        vec![verification_url(
            kind,
            "http",
            "proxied.acme.test",
            &token(id)
        )]
    );
    assert!(world.row(kind, id).await?.ordered);
    Ok(())
}

#[tokio::test]
async fn a_record_that_is_gone_is_said_and_written_down() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::Dashboard;
    let served = Flags {
        provisioned: true,
        ..ORDERED
    };
    let gone = world
        .add_domain(kind, "gone.acme.test", served, Utc::now())
        .await?;
    let (status, answer) = site.get(&path(kind, "check-dns", gone)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isVerified"], json!(false));
    assert_eq!(answer["records"][0]["outcome"], json!("NameNotFound"));
    assert!(answer.get("certificate").is_none(), "{answer}");
    let row = world.row(kind, gone).await?;
    assert!(!row.verified && !row.ordered && !row.provisioned, "{row:?}");

    // verify-cname refuses it, with what was looked up, what answered in OneUptime's place and
    // when it is looked up again.
    world.dns.point("gone.acme.test", "elsewhere.test");
    let address = verification_url(kind, "http", "gone.acme.test", &token(gone));
    world.reach.answer(&address, 404);
    let (status, refusal) = site.get(&path(kind, "verify-cname", gone)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(
        message(&refusal),
        format!("We looked up the CNAME record of gone.acme.test and got elsewhere.test, but expected {TARGET}. Change the record's value to {TARGET}. A request to gone.acme.test did not reach OneUptime: it answered with HTTP 404. We keep checking every 15 minutes for the next hour, and less often after that.")
    );
    assert!(world.ca.ordered().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_failed_order_is_kept_with_its_cause_and_shown_within_its_window() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let name = "caa.acme.test";
    let id = world
        .add_domain(kind, name, Flags::default(), Utc::now())
        .await?;
    world.dns.point(name, TARGET);
    let refused = caa(name);
    world
        .ca
        .failing
        .lock()
        .insert(name.to_string(), refused.clone());

    let failed = json!({
        "certificateStatus": "Failed",
        "certificateError": refused.message,
    });
    let (status, answer) = site.get(&path(kind, "check-dns", id)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["certificate"], failed);
    // Kept with its cause, so the owners' daily notice knows whose move it is.
    let failures = failures_of(world.cache.as_ref(), &[name.to_string()]).await;
    let kept = failures.get(name).ok_or("the failure was not kept")?;
    assert_eq!(kept.cause.as_deref(), Some("caa"));
    let row = world.row(kind, id).await?;
    assert!(row.verified && !row.ordered, "{row:?}");

    // Clicked again within the window: how the last order went, and no other order.
    let (_, again) = site.get(&path(kind, "check-dns", id)).await?;
    assert_eq!(again["certificate"], failed);
    let (status, refusal) = site.get(&path(kind, "order-ssl", id)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refusal}");
    assert_eq!(
        message(&refusal),
        format!("A certificate was ordered for this domain less than 15 minutes ago, and the order failed: {} Please try again later.", refused.message)
    );
    assert_eq!(world.ca.ordered().len(), 1);

    // The Status column says it too.
    let (_, listed) = site
        .get(&path(kind, "certificates", world.status_page_id))
        .await?;
    assert_eq!(listed["domains"][0]["domainId"], json!(id.to_string()));
    assert_eq!(
        listed["domains"][0]["lastOrderError"],
        json!(refused.message)
    );
    assert_eq!(
        listed["domains"][0]["lastOrderFailedAt"],
        json!(kept.failed_at)
    );
    assert!(listed["domains"][0].get("expiresAt").is_none());
    Ok(())
}

#[tokio::test]
async fn an_uploaded_or_an_expired_certificate_is_told_apart_from_a_free_one_that_serves(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::Form;
    let now = Utc::now();
    let uploaded = world
        .add_domain(
            kind,
            "own.acme.test",
            Flags {
                custom: true,
                ..Flags::default()
            },
            now,
        )
        .await?;
    world.dns.point("own.acme.test", TARGET);
    let (_, answer) = site.get(&path(kind, "check-dns", uploaded)).await?;
    assert_eq!(
        answer["certificate"],
        json!({ "certificateStatus": "Uploaded" })
    );
    assert!(world.ca.ordered().is_empty());

    // Expired: ordered now, for somebody who has just fixed what kept its renewals failing.
    let expired = world
        .add_domain(kind, "expired.acme.test", ORDERED, now)
        .await?;
    world.dns.point("expired.acme.test", TARGET);
    store_certificate(
        &world.pool,
        "expired.acme.test",
        now - Duration::days(91),
        now - Duration::days(1),
    )
    .await?;
    let (_, answer) = site.get(&path(kind, "check-dns", expired)).await?;
    assert_eq!(
        answer["certificate"],
        json!({ "certificateStatus": "Issuing" })
    );
    assert_eq!(world.ca.ordered(), vec!["expired.acme.test".to_string()]);
    assert!(certificate_of(&world.pool, "expired.acme.test")
        .await?
        .is_some_and(|expires_at| expires_at > now));
    Ok(())
}

#[tokio::test]
async fn an_order_carries_on_after_the_answer_and_after_whoever_asked_has_gone() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    *world.ca.takes.lock() = std::time::Duration::from_millis(400);
    let mut rows = Vec::new();
    for name in ["slow.acme.test", "closed.acme.test"] {
        let id = world.add_domain(kind, name, VERIFIED, Utc::now()).await?;
        world.reaches(kind, name, id);
        rows.push(
            world
                .certs
                .of(kind)
                .find(id)
                .await?
                .ok_or("the domain is not there")?,
        );
    }
    let soon = std::time::Duration::from_millis(50);

    // Check now answers once it has waited long enough.
    let answer = order_once_cname_is_verified(&world.certs, kind, &rows[0], soon).await;
    assert_eq!(
        answer.certificate_status,
        CustomDomainCertificateStatus::Issuing
    );
    // A browser that goes away drops the request, not the order.
    let dropped = tokio::time::timeout(soon, order_on_demand(&world.certs, kind, &rows[1])).await;
    assert!(dropped.is_err(), "{dropped:?}");

    for row in &rows {
        let mut tries = 0;
        while !world.row(kind, row.id).await?.ordered {
            tries += 1;
            assert!(tries < 100, "{} was not ordered", row.full_domain);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(certificate_of(&world.pool, &row.full_domain)
            .await?
            .is_some());
        // Its lock was given back.
        let lock = world.certs.orders().try_lock(&row.full_domain).await;
        let lock = lock.ok_or("the order kept its lock")?;
        world.certs.orders().release(lock).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Order SSL
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn order_ssl_orders_once_for_a_verified_domain_without_a_certificate() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    for (name, flags, refusal) in [
        (
            "unverified.acme.test",
            Flags::default(),
            "CNAME is not verified. Please verify CNAME first before you provision SSL.",
        ),
        (
            "served.acme.test",
            Flags {
                provisioned: true,
                ..ORDERED
            },
            "SSL is already provisioned.",
        ),
        (
            "own.acme.test",
            Flags {
                custom: true,
                ..VERIFIED
            },
            "This domain uses a certificate you uploaded, so there is no free SSL certificate to order for it.",
        ),
    ] {
        let id = world.add_domain(kind, name, flags, now).await?;
        let (status, answer) = site.get(&path(kind, "order-ssl", id)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(message(&answer), refusal);
    }
    assert!(world.ca.ordered().is_empty());

    let id = world
        .add_domain(kind, "new.acme.test", VERIFIED, now)
        .await?;
    world.dns.point("new.acme.test", TARGET);
    let (status, answer) = site.get(&path(kind, "order-ssl", id)).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let row = world.row(kind, id).await?;
    assert!(row.ordered && !row.provisioned, "{row:?}");
    let (status, answer) = site.get(&path(kind, "order-ssl", id)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(
        message(&answer),
        "A certificate was ordered for this domain less than 15 minutes ago. Please try again later."
    );
    assert_eq!(world.ca.ordered(), vec!["new.acme.test".to_string()]);

    // Its record gone since it was verified: refused before anything is spent, and unverified.
    let moved = world
        .add_domain(kind, "moved.acme.test", VERIFIED, now)
        .await?;
    let (status, answer) = site.get(&path(kind, "order-ssl", moved)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        message(&answer),
        "Cname is not valid for domain moved.acme.test"
    );
    assert!(!world.row(kind, moved).await?.verified);
    assert_eq!(world.ca.ordered().len(), 1);
    Ok(())
}

#[tokio::test]
async fn nothing_ordered_gives_the_domains_window_back() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::Dashboard;
    let name = "busy.acme.test";
    let id = world.add_domain(kind, name, VERIFIED, Utc::now()).await?;
    world.dns.point(name, TARGET);

    // One of the sweeps is ordering the name.
    let sweeps = world
        .certs
        .orders()
        .try_lock(name)
        .await
        .ok_or("the lock was not taken")?;
    let (status, answer) = site.get(&path(kind, "order-ssl", id)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(
        message(&answer),
        "A certificate for this domain is being ordered right now. Please try again in a few minutes."
    );
    let (_, answer) = site.get(&path(kind, "check-dns", id)).await?;
    assert_eq!(
        answer["certificate"],
        json!({ "certificateStatus": "Issuing" })
    );
    assert!(world.ca.ordered().is_empty());
    world.certs.orders().release(sweeps).await;

    // The next click may order: nothing was before.
    let (status, answer) = site.get(&path(kind, "order-ssl", id)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.ca.ordered(), vec![name.to_string()]);
    Ok(())
}

#[tokio::test]
async fn a_project_places_five_orders_on_demand_in_a_window_and_the_installation_counts_them(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let window = window_index(Utc::now());
    let mut answers = Vec::new();
    for index in 0..6 {
        let name = format!("d{index}.acme.test");
        let id = world.add_domain(kind, &name, VERIFIED, Utc::now()).await?;
        world.dns.point(&name, TARGET);
        answers.push(site.get(&path(kind, "order-ssl", id)).await?);
    }
    if window_index(Utc::now()) != window {
        // The window turned over half way: the sixth order found a new one.
        return Ok(());
    }
    let (sixth, first) = answers.split_last().ok_or("no answers")?;
    assert!(
        first.iter().all(|(status, _)| *status == StatusCode::OK),
        "{first:?}"
    );
    assert_eq!(sixth.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        message(&sixth.1),
        "This installation has used up its new certificates from Let's Encrypt for the moment. Nothing was ordered: the certificate is ordered automatically shortly, or you can try again in 15 minutes."
    );
    assert_eq!(world.ca.ordered().len(), 5);
    // The project's share asked first, the installation's allowance taken by the orders placed.
    let share = format!(
        "{SHARE_NAMESPACE}-{ON_DEMAND_SHARE}-{}-{window}",
        world.project_id
    );
    assert_eq!(world.count(&share).await?.as_deref(), Some("6"));
    let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
    assert_eq!(world.count(&allowance).await?.as_deref(), Some("5"));
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Reissue SSL
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_certificate_is_reissued_once_a_day() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let now = Utc::now();
    for (index, kind) in KINDS.into_iter().enumerate() {
        let name = format!("again{index}.acme.test");
        let id = world.add_domain(kind, &name, ORDERED, now).await?;
        world.dns.point(&name, TARGET);
        let expires_at = micros(now + Duration::days(60));
        store_certificate(
            &world.pool,
            &name,
            micros(now - Duration::days(30)),
            expires_at,
        )
        .await?;
        let (status, answer) = site.get(&path(kind, "reissue-ssl", id)).await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})));
        assert!(certificate_of(&world.pool, &name)
            .await?
            .is_some_and(|renewed| renewed > expires_at));
        assert!(reissue_asked_at(world, kind, id).await?.is_some());

        let (status, answer) = site.get(&path(kind, "reissue-ssl", id)).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
        let said = message(&answer);
        assert!(
            said.starts_with("A certificate reissue was already requested for this domain in the last 24\u{a0}hours.")
                && said.contains("Please try again in 23\u{a0}hours 59\u{a0}minutes."),
            "{said}"
        );
        assert_eq!(world.ca.ordered().len(), index + 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_reissue_that_orders_nothing_does_not_count_and_one_that_fails_does() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    for (name, flags, refusal) in [
        (
            "own.acme.test",
            Flags {
                custom: true,
                ..ORDERED
            },
            "This domain uses a certificate you uploaded yourself, so there is no Let's Encrypt certificate to reissue. Please edit this domain and upload a new certificate instead.",
        ),
        (
            "unverified.acme.test",
            Flags::default(),
            "CNAME is not verified. Please verify CNAME first before you reissue the SSL certificate.",
        ),
        (
            "unordered.acme.test",
            VERIFIED,
            "No SSL certificate has been ordered for this domain yet. One is ordered automatically once its CNAME record is verified.",
        ),
    ] {
        let id = world.add_domain(kind, name, flags, now).await?;
        let (status, answer) = site.get(&path(kind, "reissue-ssl", id)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(message(&answer), refusal);
        assert_eq!(reissue_asked_at(world, kind, id).await?, None);
    }

    let name = "again.acme.test";
    let id = world.add_domain(kind, name, ORDERED, now).await?;
    world.dns.point(name, TARGET);

    // Being ordered right now: refused, and the day's reissue left alone.
    let renewal = world
        .certs
        .orders()
        .try_lock(name)
        .await
        .ok_or("the lock was not taken")?;
    let (status, answer) = site.get(&path(kind, "reissue-ssl", id)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert!(message(&answer).contains("is being ordered right now"));
    assert_eq!(reissue_asked_at(world, kind, id).await?, None);
    world.certs.orders().release(renewal).await;

    // This window's new certificates used up: nothing is ordered, so it is given back.
    let window = window_index(Utc::now());
    for _ in 0..12 {
        world
            .certs
            .orders()
            .take_allowance(CertificateOrderReason::Reissue, Utc::now(), name)
            .await;
    }
    let (status, answer) = site.get(&path(kind, "reissue-ssl", id)).await?;
    if window_index(Utc::now()) == window {
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
        assert!(message(&answer).contains("this does not count as your reissue"));
        assert_eq!(reissue_asked_at(world, kind, id).await?, None);
        assert!(world.ca.ordered().is_empty());
    }

    // Refused by the CA: it says why, and the day is spent.
    let refused = world
        .add_domain(kind, "refused.acme.test", ORDERED, now)
        .await?;
    world.dns.point("refused.acme.test", TARGET);
    world
        .ca
        .failing
        .lock()
        .insert("refused.acme.test".to_string(), caa("refused.acme.test"));
    world
        .cache
        .delete(&format!(
            "{ALLOWANCE_NAMESPACE}-window-{}",
            window_index(Utc::now())
        ))
        .await?;
    let (status, answer) = site.get(&path(kind, "reissue-ssl", refused)).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert!(
        message(&answer).starts_with(&caa("refused.acme.test").message),
        "{answer}"
    );
    assert!(reissue_asked_at(world, kind, refused).await?.is_some());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Who may
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn changing_a_domain_takes_what_editing_it_takes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let allow = |permission: &str| UserPermission::allow(permission);
    for (index, (kind, may, may_not)) in [
        (
            CustomDomainKind::StatusPage,
            vec!["ProjectAdmin", "ProjectMember", "StatusPageMember"],
            vec!["Viewer", "StatusPageViewer", "ReadStatusPageDomain"],
        ),
        (
            CustomDomainKind::Dashboard,
            vec!["ProjectMember", "DashboardMember", "SettingsMember"],
            vec!["Viewer", "DashboardViewer", "ReadDashboardDomain"],
        ),
        (
            CustomDomainKind::Form,
            vec!["ProjectAdmin", "EditForm", "FormAdmin"],
            vec!["Viewer", "ProjectMember", "ReadFormDomain"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("who{index}.acme.test");
        let id = world
            .add_domain(kind, &name, Flags::default(), Utc::now())
            .await?;
        for action in ["check-dns", "verify-cname", "order-ssl", "reissue-ssl"] {
            let uri = path(kind, action, id);
            let (status, _) = site.get_as(None, &uri).await?;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
            for permission in &may_not {
                // Reading it, too, so the refusal is of the change.
                let reader = site.sign_in(&[allow(permission)])?;
                let (status, answer) = site.get_as(Some(&reader), &uri).await?;
                assert_eq!(
                    status,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{permission} {uri}: {answer}"
                );
            }
        }
        assert!(world.reach.asked().is_empty(), "{kind:?}");
        for permission in &may {
            let editor = site.sign_in(&[allow(permission), allow("ReadForm")])?;
            let (status, answer) = site
                .get_as(Some(&editor), &path(kind, "check-dns", id))
                .await?;
            assert_eq!(status, StatusCode::OK, "{permission} {kind:?}: {answer}");
            assert_eq!(answer["isVerified"], json!(false));
        }
        world.reach.asked.lock().clear();
    }
    Ok(())
}

#[tokio::test]
async fn a_domain_the_caller_may_not_change_is_never_told_from_one_that_is_not_there() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let elsewhere = World::new(pool.clone(), targets(TARGET)).await?;
    let site = Site::new(pool).await?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let label = |name: &'static str| {
        let pool = world.pool.clone();
        let project = world.project_id;
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
                   VALUES ($1, $2, $3, $4, '#2ecc71', 1)"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("label-{}", id.simple()))
            .execute(&pool)
            .await?;
            Ok::<_, sqlx::Error>(id)
        }
    };
    let (theirs, others) = (label("Theirs").await?, label("Others").await?);
    let tag = |label: Uuid| {
        sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
            .bind(world.status_page_id)
            .bind(label)
            .execute(&world.pool)
    };
    tag(others).await?;
    let id = world
        .add_domain(kind, "scoped.acme.test", Flags::default(), Utc::now())
        .await?;
    let another = elsewhere
        .add_domain(kind, "another.acme.test", Flags::default(), Utc::now())
        .await?;
    // May edit the domains of the status pages labelled `theirs`.
    let scoped = |permission: &str| {
        UserPermission::allow(permission)
            .with_scope(PermissionScope::Labels)
            .with_labels([theirs.to_string()])
    };
    let editor = site.sign_in(&[
        scoped("ReadProjectStatusPage"),
        scoped("ReadStatusPageDomain"),
        scoped("EditStatusPageDomain"),
    ])?;
    for (who, domain) in [
        (&editor, id),
        (&site.owner, another),
        (&site.owner, Uuid::new_v4()),
    ] {
        for action in ["check-dns", "verify-cname", "order-ssl", "reissue-ssl"] {
            let (status, answer) = site.get_as(Some(who), &path(kind, action, domain)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{action}: {answer}");
            assert_eq!(message(&answer), DOMAIN_NOT_CHANGEABLE_MESSAGE);
        }
    }
    assert!(world.reach.asked().is_empty());
    // Nor is its certificate listed to them.
    let listing = path(kind, "certificates", world.status_page_id);
    let (status, listed) = site.get_as(Some(&editor), &listing).await?;
    assert_eq!((status, listed), (StatusCode::OK, json!({ "domains": [] })));

    // Labelled as theirs, it is theirs to change and to read.
    tag(theirs).await?;
    let (status, answer) = site
        .get_as(Some(&editor), &path(kind, "check-dns", id))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, listed) = site.get_as(Some(&editor), &listing).await?;
    assert_eq!(
        listed,
        json!({ "domains": [{ "domainId": id.to_string() }] })
    );

    let (status, answer) = site
        .get(&format!("/api{}/check-dns/not-an-id", kind.crud_path()))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message(&answer), "The domain ID is not valid.");
    Ok(())
}

#[tokio::test]
async fn custom_domains_that_are_off_are_said_to_be_off() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let off = CnameTargets::default();
    let site = Site::of(World::new(pool, off).await?, false)?;
    for kind in KINDS {
        let id = site
            .world
            .add_domain(kind, "off.acme.test", VERIFIED, Utc::now())
            .await?;
        for action in ["check-dns", "verify-cname", "order-ssl", "reissue-ssl"] {
            let (status, answer) = site.get(&path(kind, action, id)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            assert_eq!(message(&answer), CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE);
        }
    }
    assert!(site.world.ca.ordered().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The server's readiness, and the Status column
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn whoever_may_read_the_domains_reads_what_this_server_still_needs() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool.clone()).await?;
    let variables = [
        "STATUS_PAGE_CNAME_RECORD",
        "DASHBOARD_CNAME_RECORD",
        // Forms go through the status pages' record.
        "STATUS_PAGE_CNAME_RECORD",
    ];
    for (kind, variable) in KINDS.into_iter().zip(variables) {
        let uri = format!("/api{}/server-readiness", kind.crud_path());
        let (status, answer) = site.get(&uri).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["target"], json!(TARGET));
        assert!(answer["checkedAt"].is_string());
        assert_eq!(
            answer["checks"],
            json!([
                { "id": "TargetSet", "outcome": "Pass", "values": { "target": TARGET, "variable": variable } },
                { "id": "TargetResolves", "outcome": "Pass", "values": { "target": TARGET, "addresses": "203.0.113.7" } },
                { "id": "Port80", "outcome": "Pass", "values": { "target": TARGET } },
                { "id": "Port443", "outcome": "Pass", "values": { "target": TARGET } },
                { "id": "FreeCertificates", "outcome": "Warn", "values": {} },
            ])
        );
        let (status, _) = site.get_as(None, &uri).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let stranger = site.sign_in(&[UserPermission::allow("ReadProjectIncident")])?;
        let (status, _) = site.get_as(Some(&stranger), &uri).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    // On OneUptime Cloud there is nothing for a customer to set.
    let cloud = Site::of(World::new(pool, targets(TARGET)).await?, true)?;
    let (status, answer) = cloud
        .get("/api/status-page-domain/server-readiness")
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({ "target": TARGET, "checks": [] }));
    Ok(())
}

#[tokio::test]
async fn the_status_column_reads_each_domains_expiry() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let site = Site::new(pool).await?;
    let world = &site.world;
    let expires_at = DateTime::parse_from_rfc3339("2027-06-15T12:00:00Z")?.with_timezone(&Utc);
    for kind in KINDS {
        let (_, _, page) = world.parent(kind);
        let name = format!("{}.acme.test", world.parent(kind).0.to_lowercase());
        let id = world.add_domain(kind, &name, ORDERED, Utc::now()).await?;
        store_certificate(
            &world.pool,
            &name,
            expires_at - Duration::days(90),
            expires_at,
        )
        .await?;
        let (status, answer) = site.get(&path(kind, "certificates", page)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer,
            json!({ "domains": [{ "domainId": id.to_string(), "expiresAt": "2027-06-15T12:00:00.000Z" }] })
        );
        let (_, none) = site
            .get(&path(kind, "certificates", Uuid::new_v4()))
            .await?;
        assert_eq!(none, json!({ "domains": [] }));
        let (status, answer) = site
            .get(&format!("/api{}/certificates/not-an-id", kind.crud_path()))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(message(&answer), "The ID is not valid.");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// On Valkey
// ---------------------------------------------------------------------------------------

/// On a server with Valkey, every replica and the Node release keep an order's window, share and
/// failure under the same keys.
#[tokio::test]
async fn on_valkey_the_orders_are_kept_under_nodes_keys() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let ca = FakeCa {
        // Let's Encrypt's allowance is one key for the whole installation, which other suites
        // count in too: another ACME server's orders take none of it.
        lets_encrypt: false,
        ..FakeCa::new(pool.clone())
    };
    let keeping = Keeping {
        cache: Arc::clone(&valkey) as Arc<dyn CacheBackend>,
        counters: Arc::clone(&valkey) as Arc<dyn AtomicCacheBackend>,
        locks: Semaphore::from_backend(Some(valkey.as_ref())),
    };
    let site = Site::of(
        World::over(pool, targets(TARGET), ca, keeping).await?,
        false,
    )?;
    let world = &site.world;
    let kind = CustomDomainKind::StatusPage;
    let name = format!("valkey-{}.acme.test", world.project_id.simple());
    let id = world
        .add_domain(kind, &name, Flags::default(), Utc::now())
        .await?;
    world.dns.point(&name, TARGET);
    world.ca.failing.lock().insert(name.clone(), caa(&name));
    let window = window_index(Utc::now());
    let share = format!(
        "{SHARE_NAMESPACE}-{ON_DEMAND_SHARE}-{}-{window}",
        world.project_id
    );
    let on_demand = format!("{ON_DEMAND_NAMESPACE}-{name}");
    let failure = format!("{FAILURE_NAMESPACE}-{name}");

    let checked = async {
        let (_, answer) = site.get(&path(kind, "check-dns", id)).await?;
        assert_eq!(answer["certificate"]["certificateStatus"], json!("Failed"));
        // The window holds why the order failed, and the failure its cause.
        assert_eq!(valkey.get(&on_demand).await?, Some(caa(&name).message));
        let kept: Value =
            serde_json::from_str(&valkey.get(&failure).await?.ok_or("no failure kept")?)?;
        assert_eq!(kept["cause"], json!("caa"));
        assert_eq!(kept["failures"], json!(1));
        if window_index(Utc::now()) == window {
            assert_eq!(valkey.get(&share).await?.as_deref(), Some("1"));
        }
        // Clicked on another replica: the same answer, and no other order.
        let (_, again) = site.get(&path(kind, "check-dns", id)).await?;
        assert_eq!(again["certificate"], answer["certificate"]);
        assert_eq!(world.ca.ordered().len(), 1);
        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await;
    for key in [&share, &on_demand, &failure] {
        valkey.delete(key).await?;
    }
    checked
}
