//! An OpenStack project notice on PostgreSQL: its webhook's address, and who its preview was
//! of, are kept encrypted at rest (#14798). The routes the Dashboard calls and the job that
//! sends read them, and nobody is told at an address an operator has not seen.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::{encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks;
use ou_domain_core::infra_jobs::openstack_notices_send::run_send_project_notices;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = "openstack-notices-secret";
/// Resolves nowhere, so a send is refused before anything leaves this computer.
const WEBHOOK: &str = "https://hooks.billing.invalid/services/secret-path";

struct Cloud {
    pool: PgPool,
    app: Router,
    people: Arc<InMemoryAuthResolver>,
    jwt: String,
    owner: Uuid,
    project: Uuid,
    cloud: Uuid,
    service: Arc<PgService>,
    audit: Arc<RecordingAuditEmitter>,
}

/// The session of somebody with one permission in the project.
fn signed_in(
    people: &InMemoryAuthResolver,
    person: Uuid,
    project: Uuid,
    permission: &str,
) -> Res<String> {
    people.set_user_global_permissions(
        person.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    people.set_user_tenant_permissions(
        person.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow(permission)],
        },
        Vec::new(),
    );
    Ok(people.sign_user_jwt(&UserSessionClaims {
        user_id: person.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?)
}

impl Cloud {
    /// A cloud with one project, "Billing Team", which runs an instance on a host.
    async fn new(pool: &PgPool) -> Res<Self> {
        let (project, owner, cloud) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Cloud', 'cloud', 1)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, 'owner@cloud.test', 'Owner', 'owner', 1)"#,
        )
        .bind(owner)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'Prod OS', 'prod-os', 1)"#,
        )
        .bind(cloud)
        .bind(project)
        .execute(pool)
        .await?;
        for (kind, external, name, host, os_project) in [
            ("Project", "os-proj-1", "Billing Team", None, None),
            ("Hypervisor", "hv-1", "compute-01", Some("compute-01"), None),
            (
                "Instance",
                "inst-1",
                "billing-vm-1",
                Some("compute-01"),
                Some("os-proj-1"),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource"
                   ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                    "hypervisorName", "openStackProjectId", "lastSeenAt", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(cloud)
            .bind(kind)
            .bind(external)
            .bind(name)
            .bind(host)
            .bind(os_project)
            .execute(pool)
            .await?;
        }

        let resolver = Arc::new(InMemoryAuthResolver::new("jwt-secret"));
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let jwt = signed_in(&resolver, owner, project, "ProjectOwner")?;
        let mut state = CoreDomainState::with_refusing_providers(
            CoreDomainConfig {
                encryption_secret: SECRET.to_string(),
                ..CoreDomainConfig::default()
            },
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
            Arc::new(LocalCacheBackend::new(64)),
            &EnvSource::new(),
        );
        let mut hooks = PgHookRegistry::new();
        register_connection_and_credential_hooks(&mut hooks)?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                hooks,
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        state.records = Some(Arc::clone(&service));
        Ok(Self {
            pool: pool.clone(),
            app: build_router(Arc::new(state)),
            people: resolver,
            jwt,
            owner,
            project,
            cloud,
            service,
            audit,
        })
    }

    /// A notice of "Billing Team", saved through the service as the API saves one.
    async fn notice(&self, tells: Value) -> Result<Uuid, ou_db_pg::DbError> {
        let mut row = json!({
            "projectId": self.project.to_string(),
            "openStackCloudId": self.cloud.to_string(),
            "openStackProjectId": "os-proj-1",
        });
        for (column, value) in tells.as_object().into_iter().flatten() {
            row[column] = value.clone();
        }
        let table = find_table("OpenStackProjectNotice")
            .ok_or_else(|| ou_db_pg::DbError::BadData("no table".to_string()))?;
        let row = row.as_object().cloned().unwrap_or_default();
        let saved = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        ou_db_pg::extract_uuid(&saved.record["_id"])
    }

    async fn post(&self, route: &str, body: Value) -> Res<(StatusCode, Value)> {
        self.post_as(&self.jwt, route, body).await
    }

    async fn post_as(&self, jwt: &str, route: &str, body: Value) -> Res<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/openstack-project-notice/{route}"))
            .header("cookie", format!("user-token={jwt}"))
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Sees who the notice tells, and turns it on from there.
    async fn turn_on(&self, notice: Uuid) -> Res<Value> {
        let (status, preview) = self.post(&format!("preview/{notice}"), json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{preview}");
        let token = json!({ "previewToken": preview["previewToken"] });
        let (status, answer) = self.post(&format!("turn-on/{notice}"), token).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(preview)
    }

    /// Who a failure of the host would tell.
    async fn told(&self) -> Res<Value> {
        let part = json!({ "kind": "Hypervisor", "externalId": "hv-1" });
        let (status, answer) = self
            .post(&format!("who-would-be-told/{}", self.cloud), part)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer["told"].clone())
    }

    /// What became of a delivery of `notice`, once the job ran: its status, and why.
    async fn delivered(&self, notice: Uuid) -> Res<(String, String)> {
        let delivery = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNoticeDelivery"
               ("_id", "projectId", "openStackCloudId", "openStackProjectNoticeId",
                "openStackProjectId", "event", "dedupeKey", "partKey", "facts", "version")
               VALUES ($1, $2, $3, $4, 'os-proj-1', 'Test', $5, 'Hypervisor:hv-1', '{}', 1)"#,
        )
        .bind(delivery)
        .bind(self.project)
        .bind(self.cloud)
        .bind(notice)
        .bind(delivery.to_string())
        .execute(&self.pool)
        .await?;
        let mut env = EnvSource::new();
        env.set("ENCRYPTION_SECRET", SECRET);
        let deps = ExecutorDeps::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_env(env);
        run_send_project_notices(&deps, Utc::now).await?;
        Ok(sqlx::query_as(
            r#"SELECT "status", COALESCE("statusMessage", '') FROM "OpenStackProjectNoticeDelivery"
               WHERE "_id" = $1"#,
        )
        .bind(delivery)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// A notice's webhook, saved, previewed and turned on: its address and its preview's recipient
/// are ciphertext in the table, the operator and the sender read them, and a failed send says
/// no more of the address than its host.
#[tokio::test]
async fn a_notice_s_webhook_is_kept_encrypted_and_told_once_an_operator_has_seen_it() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    let notice = cloud.notice(json!({ "webhookUrl": WEBHOOK })).await?;
    // Off until an operator has seen who it tells.
    assert_eq!(cloud.told().await?, json!([]));
    assert_eq!(cloud.delivered(notice).await?.0, "Skipped");

    let preview = cloud.turn_on(notice).await?;
    assert_eq!(preview["channel"], "Webhook");
    assert_eq!(preview["address"], WEBHOOK);
    let stored: (String, String) = sqlx::query_as(
        r#"SELECT "webhookUrl", "previewedRecipient" FROM "OpenStackProjectNotice" WHERE "_id" = $1"#,
    )
    .bind(notice)
    .fetch_one(&pool)
    .await?;
    assert!(stored.0.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert!(stored.1.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert_eq!(
        cloud.told().await?,
        json!([{
            "projectId": "os-proj-1",
            "name": "Billing Team",
            "channel": "Webhook",
            "address": WEBHOOK,
            "instanceCount": 1,
            "volumeCount": 0,
            "routerCount": 0,
            "floatingIpCount": 0,
        }])
    );
    // Sent to, and not tried again: the address resolves nowhere, and no request goes to an
    // address the check did not approve; what it says names none of it.
    let (status, why) = cloud.delivered(notice).await?;
    assert_eq!(status, "Failed", "{why}");
    assert_eq!(why, "Webhook URL could not be reached.");

    // The same recipient twice is refused, though no query could find its address.
    let again = cloud.notice(json!({ "webhookUrl": WEBHOOK })).await;
    assert!(again.is_err_and(|error| error
        .to_string()
        .contains("This project already tells that recipient.")));
    cloud
        .notice(json!({ "webhookUrl": "https://hooks.billing.invalid/another" }))
        .await?;
    Ok(())
}

/// Turning a notice on, and off again, is in the audit log with who did it, as every other change
/// of the notice is. A notice that was not turned on is not, and the log says nothing of where the
/// notice goes.
#[tokio::test]
async fn who_turns_a_notice_on_and_off_is_in_the_audit_log() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    let notice = cloud.notice(json!({ "webhookUrl": WEBHOOK })).await?;
    let unseen = json!({ "previewToken": "of no preview" });
    let (status, answer) = cloud.post(&format!("turn-on/{notice}"), unseen).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(cloud.audit.updates().is_empty());

    cloud.turn_on(notice).await?;
    let (status, answer) = cloud.post(&format!("turn-off/{notice}"), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let told = cloud.audit.updates();
    let switched: Vec<Value> = told.iter().map(|it| json!([it.before, it.after])).collect();
    let (off, on) = (json!({ "isEnabled": false }), json!({ "isEnabled": true }));
    assert_eq!(switched, [json!([off, on]), json!([on, off])]);
    for it in &told {
        assert_eq!(it.event.table_name, "OpenStackProjectNotice");
        assert_eq!(it.event.record_id, notice.to_string());
        assert_eq!(it.event.tenant_id, Some(cloud.project.to_string()));
        assert_eq!(it.event.user_id, Some(cloud.owner.to_string()));
    }
    Ok(())
}

/// A notice a server of the release before turned on is told still: its columns as Node stores
/// them, encrypted or, before `CredentialsAtRest:EncryptInPlace` reaches them, as written.
#[tokio::test]
async fn a_notice_turned_on_before_the_upgrade_is_told_still() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    let notice = cloud.notice(json!({ "webhookUrl": WEBHOOK })).await?;
    let recipient = format!("webhook:{WEBHOOK}");
    for (url, previewed, is_told) in [
        (encrypt(WEBHOOK, SECRET), encrypt(&recipient, SECRET), true),
        (WEBHOOK.to_string(), recipient.clone(), true),
        // The address changed since an operator saw it.
        (
            encrypt("https://hooks.billing.invalid/moved", SECRET),
            encrypt(&recipient, SECRET),
            false,
        ),
    ] {
        sqlx::query(
            r#"UPDATE "OpenStackProjectNotice" SET "webhookUrl" = $2, "previewedRecipient" = $3,
               "isEnabled" = true, "previewSeenAt" = now() WHERE "_id" = $1"#,
        )
        .bind(notice)
        .bind(url)
        .bind(previewed)
        .execute(&pool)
        .await?;
        let told = cloud.told().await?;
        assert_eq!(!told[0].is_null(), is_told, "{told}");
        let (status, why) = cloud.delivered(notice).await?;
        assert_eq!(status != "Skipped", is_told, "{status}: {why}");
    }
    Ok(())
}

/// An email's address is nobody's secret, and one recipient is told by its case or not.
#[tokio::test]
async fn an_email_recipient_is_one_whatever_its_case() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    let notice = cloud
        .notice(json!({ "email": "Billing@Example.com" }))
        .await?;
    assert!(cloud
        .notice(json!({ "email": "billing@example.com" }))
        .await
        .is_err());
    assert!(cloud.notice(json!({})).await.is_err());
    let preview = cloud.turn_on(notice).await?;
    assert_eq!(preview["channel"], "Email");
    assert_eq!(
        cloud.told().await?[0]["address"]
            .as_str()
            .map(str::to_lowercase),
        Some("billing@example.com".to_string())
    );
    Ok(())
}

/// #15647: `POST /openstack-project-notice/who-would-be-told/:cloudId` answers through
/// `openstack_notice_writer::decide` for both a single inventory part (`{ kind, externalId }`)
/// and planned maintenance parts (`{ parts }`), returning Node's exact shape with `summary`,
/// `isReachKnown`, `ofNoProject`, deduplicated `told` holdings, and grouped `notTold` reasons.
#[tokio::test]
async fn who_would_be_told_matches_send_decisions_for_parts_and_maintenance() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;

    // Give the existing hypervisor an availability zone and region so maintenance-parts tests
    // can reach it by host name or by zone.
    sqlx::query(
        r#"UPDATE "OpenStackResource"
           SET "regionName" = 'RegionOne', "availabilityZone" = 'az-1'
           WHERE "projectId" = $1 AND "openStackCloudId" = $2"#,
    )
    .bind(cloud.project)
    .bind(cloud.cloud)
    .execute(&pool)
    .await?;

    // Seed additional projects and resources on compute-01 plus a second host in az-1:
    // - os-proj-1 (Billing Team): 1 instance on compute-01 + 1 on compute-02; armed email notice
    //   + second armed notice with same email in different case (must deduplicate to 1 told!)
    // - os-proj-off (Payments): 1 instance on compute-01; notice disabled -> Notices Off
    // - os-proj-stale (Analytics): 1 instance on compute-01; armed notice whose email changed -> Not Previewed
    // - os-proj-none (Search): 1 instance on compute-01; no notice -> No Recipient
    // - os-proj-gone: 1 instance on compute-01; notice exists, NO Project row -> Project Gone
    // - unattributed instance (no openStackProjectId) on compute-01 -> ofNoProject: { instanceCount: 1 }
    for (kind, external, name, host, os_project, az) in [
        ("Project", "os-proj-off", "Payments", None, None, None),
        ("Project", "os-proj-stale", "Analytics", None, None, None),
        ("Project", "os-proj-none", "Search", None, None, None),
        (
            "Hypervisor",
            "hv-2",
            "compute-02",
            Some("compute-02"),
            None,
            Some("az-1"),
        ),
        (
            "Instance",
            "inst-off",
            "pay-vm",
            Some("compute-01"),
            Some("os-proj-off"),
            None,
        ),
        (
            "Instance",
            "inst-stale",
            "ana-vm",
            Some("compute-01"),
            Some("os-proj-stale"),
            None,
        ),
        (
            "Instance",
            "inst-none",
            "search-vm",
            Some("compute-01"),
            Some("os-proj-none"),
            None,
        ),
        (
            "Instance",
            "inst-gone",
            "gone-vm",
            Some("compute-01"),
            Some("os-proj-gone"),
            None,
        ),
        (
            "Instance",
            "inst-orphan",
            "orphan-vm",
            Some("compute-01"),
            None,
            None,
        ),
        (
            "Instance",
            "inst-2",
            "billing-vm-2",
            Some("compute-02"),
            Some("os-proj-1"),
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "availabilityZone", "hypervisorName", "openStackProjectId",
                "lastSeenAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, $9, now(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(cloud.project)
        .bind(cloud.cloud)
        .bind(kind)
        .bind(external)
        .bind(name)
        .bind(az)
        .bind(host)
        .bind(os_project)
        .execute(&pool)
        .await?;
    }

    // Arm os-proj-1 with an email notice, and also insert a duplicate armed notice for the same
    // address in uppercase directly in SQL to verify deduplication in decide().
    let billing_notice = cloud.notice(json!({ "email": "ops@billing.test" })).await?;
    cloud.turn_on(billing_notice).await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "previewSeenAt", "previewedRecipient", "version")
           VALUES ($1, $2, $3, 'os-proj-1', 'OPS@BILLING.TEST', true, now(), $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project)
    .bind(cloud.cloud)
    .bind(encrypt("email:ops@billing.test", SECRET))
    .execute(&pool)
    .await?;

    // Disabled notice for os-proj-off -> Notices Off
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "version")
           VALUES ($1, $2, $3, 'os-proj-off', 'off@pay.test', false, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project)
    .bind(cloud.cloud)
    .execute(&pool)
    .await?;

    // Enabled notice whose address changed since preview -> Not Previewed
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "previewSeenAt", "previewedRecipient", "version")
           VALUES ($1, $2, $3, 'os-proj-stale', 'new@ana.test', true, now(), $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project)
    .bind(cloud.cloud)
    .bind(encrypt("email:old@ana.test", SECRET))
    .execute(&pool)
    .await?;

    // Armed notice for deleted/absent project -> Project Gone
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "previewSeenAt", "previewedRecipient", "version")
           VALUES ($1, $2, $3, 'os-proj-gone', 'gone@test.invalid', true, now(), $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project)
    .bind(cloud.cloud)
    .bind(encrypt("email:gone@test.invalid", SECRET))
    .execute(&pool)
    .await?;

    // 1. Single inventory part ({ kind, externalId })
    let (status, answer) = cloud
        .post(
            &format!("who-would-be-told/{}", cloud.cloud),
            json!({ "kind": "Hypervisor", "externalId": "hv-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["summary"], "6 instances in 5 projects");
    assert_eq!(answer["isReachKnown"], true);
    assert_eq!(answer["ofNoProject"], json!({ "instanceCount": 1 }));
    let told = answer["told"].as_array().ok_or("told array")?;
    assert_eq!(
        told.len(),
        1,
        "duplicate armed email must deduplicate: {told:?}"
    );
    assert_eq!(told[0]["projectId"], "os-proj-1");
    assert_eq!(told[0]["name"], "Billing Team");
    assert_eq!(told[0]["channel"], "Email");
    assert_eq!(told[0]["instanceCount"], 1);
    assert_eq!(told[0]["volumeCount"], 0);
    assert_eq!(told[0]["routerCount"], 0);
    assert_eq!(told[0]["floatingIpCount"], 0);
    let not_told = answer["notTold"].as_array().ok_or("notTold array")?;
    for reason in [
        "Notices Off",
        "Not Previewed",
        "No Recipient",
        "Project Gone",
    ] {
        assert!(
            not_told
                .iter()
                .any(|row| row["reason"] == reason && row["count"] == 1),
            "missing reason {reason} in {not_told:?}"
        );
    }

    // 2. Owner project on an Instance (radius.isKnown == false, ownerProjectId -> isReachKnown == true)
    let (status, inst_answer) = cloud
        .post(
            &format!("who-would-be-told/{}", cloud.cloud),
            json!({ "kind": "Instance", "externalId": "inst-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{inst_answer}");
    assert_eq!(inst_answer["isReachKnown"], true);
    assert_eq!(inst_answer["ofNoProject"], json!({}));
    assert_eq!(
        inst_answer["told"].as_array().map(Vec::len),
        Some(1),
        "{inst_answer}"
    );
    assert_eq!(inst_answer["told"][0]["projectId"], "os-proj-1");

    // 3. Maintenance parts ({ parts }) over an availability zone merges compute-01 + compute-02:
    //    Billing Team is told once with instanceCount = 2!
    let (status, maint) = cloud
        .post(
            &format!("who-would-be-told/{}", cloud.cloud),
            json!({
                "parts": [{
                    "openStackCloudId": cloud.cloud.to_string(),
                    "kind": "AvailabilityZone",
                    "name": "az-1",
                    "regionName": "RegionOne",
                }]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{maint}");
    assert_eq!(maint["summary"], "7 instances in 5 projects");
    assert_eq!(maint["isReachKnown"], true);
    assert_eq!(maint["ofNoProject"], json!({ "instanceCount": 1 }));
    assert_eq!(maint["told"].as_array().map(Vec::len), Some(1), "{maint}");
    assert_eq!(maint["told"][0]["projectId"], "os-proj-1");
    assert_eq!(maint["told"][0]["instanceCount"], 2);

    // 4. Error responses match Node: parts for another cloud -> 400; missing kind/externalId -> 400;
    //    unknown part -> 404.
    let (status, other_cloud_err) = cloud
        .post(
            &format!("who-would-be-told/{}", cloud.cloud),
            json!({
                "parts": [{
                    "openStackCloudId": Uuid::new_v4().to_string(),
                    "kind": "Hypervisor",
                    "name": "compute-01",
                }]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{other_cloud_err}");
    assert!(
        other_cloud_err
            .to_string()
            .contains("Name a host or a zone of this cloud."),
        "{other_cloud_err}"
    );

    let (status, missing_args) = cloud
        .post(&format!("who-would-be-told/{}", cloud.cloud), json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing_args}");
    assert!(
        missing_args
            .to_string()
            .contains("kind and externalId are required"),
        "{missing_args}"
    );

    let (status, missing_part) = cloud
        .post(
            &format!("who-would-be-told/{}", cloud.cloud),
            json!({ "kind": "Hypervisor", "externalId": "does-not-exist" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_part}");
    assert!(
        missing_part
            .to_string()
            .contains("That part is not in this cloud's inventory"),
        "{missing_part}"
    );

    Ok(())
}

/// A notice is turned on from its preview, which shows what a notice says. An inventory that
/// cannot be read is said to be so there, not taken for a project that is gone.
#[tokio::test]
async fn a_preview_shows_the_words_that_a_notice_sends() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    let notice = cloud.notice(json!({ "email": "ops@billing.test" })).await?;
    let preview_route = format!("preview/{notice}");
    let (status, preview) = cloud.post(&preview_route, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["projectName"], "Billing Team");
    assert_eq!(preview["instanceCount"], 1);
    assert_eq!(
        preview["example"]["subject"],
        "OpenStack notice for Billing Team: incident on a compute host"
    );
    let words = preview["example"]["markdown"].as_str().unwrap_or_default();
    for said in [
        "**A compute host has an incident.**",
        "This affects project `Billing Team`: 1 instance.",
        "Started at ",
        "You will be told again when it is resolved.",
        "You are told because whoever runs this cloud set this address",
    ] {
        assert!(words.contains(said), "{said} in {words}");
    }

    sqlx::query(r#"ALTER TABLE "OpenStackResource" RENAME TO "OpenStackResourceElsewhere""#)
        .execute(&pool)
        .await?;
    let seen = json!({ "previewToken": preview["previewToken"] });
    for (route, body) in [
        (format!("turn-on/{notice}"), seen),
        (preview_route, json!({})),
    ] {
        let (status, answer) = cloud.post(&route, body).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{route}: {answer}");
    }
    Ok(())
}

/// The page of a disabled host says that it is planned while an event in progress is on the host,
/// on its zone or on the whole of its cloud, whatever the event is called, and to everybody who
/// may read the cloud.
#[tokio::test]
async fn a_host_is_covered_by_what_is_in_progress_on_it_its_zone_or_its_cloud() -> Res<()> {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::new(&pool).await?;
    sqlx::query(
        r#"UPDATE "OpenStackResource"
           SET "regionName" = 'RegionOne', "availabilityZone" = 'az-1'
           WHERE "openStackCloudId" = $1"#,
    )
    .bind(cloud.cloud)
    .execute(&pool)
    .await?;
    let on = |kind: &str, name: &str, region: &str| {
        Some(json!([{
            "openStackCloudId": cloud.cloud,
            "kind": kind,
            "name": name,
            "regionName": region,
        }]))
    };
    let host = on("Hypervisor", "Compute-01.example.internal", "RegionOne");
    for (order, state, events) in [
        (
            1i16,
            "Scheduled",
            vec![("compute-01, next month", host.clone(), true)],
        ),
        (
            2,
            "Ongoing",
            vec![
                ("Kernel upgrade", host.clone(), true),
                (
                    "Power work",
                    on("AvailabilityZone", "az-1", "RegionOne"),
                    true,
                ),
                ("New release", None, true),
                (
                    "Beside compute-01",
                    on("Hypervisor", "compute-02", "RegionOne"),
                    true,
                ),
                (
                    "Another compute-01",
                    on("Hypervisor", "compute-01", "RegionTwo"),
                    true,
                ),
                ("The office of compute-01", None, false),
            ],
        ),
        (3, "Ended", vec![("compute-01, last month", host, true)]),
    ] {
        let state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("projectId", "name", "slug", "color", "order",
                "isScheduledState", "isOngoingState", "isEndedState", "version")
               VALUES ($1, $2::text, lower($2::text), '#000000', $3,
                       $2::text = 'Scheduled', $2::text = 'Ongoing', $2::text = 'Ended', 1)
               RETURNING "_id""#,
        )
        .bind(cloud.project)
        .bind(state)
        .bind(order)
        .fetch_one(&pool)
        .await?;
        for (title, parts, is_linked) in events {
            let event: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "ScheduledMaintenance"
                   ("projectId", "title", "slug", "currentScheduledMaintenanceStateId",
                    "startsAt", "endsAt", "openStackParts", "version")
                   VALUES ($1, $2, gen_random_uuid()::text, $3,
                           now(), now() + interval '1 hour', $4, 1)
                   RETURNING "_id""#,
            )
            .bind(cloud.project)
            .bind(title)
            .bind(state)
            .bind(parts)
            .fetch_one(&pool)
            .await?;
            if is_linked {
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceOpenStackCloud"
                       ("scheduledMaintenanceId", "openStackCloudId") VALUES ($1, $2)"#,
                )
                .bind(event)
                .bind(cloud.cloud)
                .execute(&pool)
                .await?;
            }
        }
    }

    let route = format!("maintenance-covering/{}", cloud.cloud);
    let host = json!({ "hostName": "compute-01", "regionName": "RegionOne" });
    let titles = |answer: &Value| {
        let events = answer["events"].as_array().into_iter().flatten();
        let mut titles: Vec<String> = events.map(|event| event["title"].to_string()).collect();
        titles.sort();
        titles.join(", ")
    };
    let (status, answer) = cloud.post(&route, host.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        titles(&answer),
        r#""Kernel upgrade", "New release", "Power work""#
    );

    // Somebody who may read no events is told that there are some, not what they are called.
    let reader = signed_in(
        &cloud.people,
        Uuid::new_v4(),
        cloud.project,
        "ReadOpenStackCloud",
    )?;
    let (status, answer) = cloud.post_as(&reader, &route, host).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(titles(&answer), r#""", "", """#);
    Ok(())
}

#[tokio::test]
async fn who_would_be_told_by_part_computes_blast_radius_and_checks_errors() -> Res<()> {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let cloud = Cloud::new(&pool).await?;
    let route = format!("who-would-be-told/{}", cloud.cloud);

    // Missing kind / externalId -> 400 BadData
    let (status, _) = cloud.post(&route, json!({ "kind": "Hypervisor" })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Unknown part -> 404 NotFound
    let (status, _) = cloud
        .post(
            &route,
            json!({ "kind": "Hypervisor", "externalId": "hv-none" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Known Hypervisor with no armed notice -> reports 1 instance with No Recipient
    let (status, answer) = cloud
        .post(
            &route,
            json!({ "kind": "Hypervisor", "externalId": "hv-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["summary"], json!("1 instance in 1 project"));
    assert_eq!(answer["notTold"][0]["reason"], json!("No Recipient"));

    // Once a notice is armed for os-proj-1 -> blast radius resolves "Billing Team" in told
    let notice = cloud.notice(json!({ "webhookUrl": WEBHOOK })).await?;
    cloud.turn_on(notice).await?;
    let (status, answer) = cloud
        .post(
            &route,
            json!({ "kind": "Hypervisor", "externalId": "hv-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(
        answer.to_string().contains("Billing Team"),
        "expected Billing Team in who-would-be-told response: {answer}"
    );
    Ok(())
}
