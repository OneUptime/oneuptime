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
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_parity::register_connection_and_credential_hooks;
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
    jwt: String,
    project: Uuid,
    cloud: Uuid,
    service: Arc<PgService>,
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
        resolver.set_user_global_permissions(
            owner.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            owner.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectOwner")],
            },
            Vec::new(),
        );
        let jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: owner.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let state = CoreDomainState::with_refusing_providers(
            CoreDomainConfig {
                encryption_secret: SECRET.to_string(),
                ..CoreDomainConfig::default()
            },
            resolver as Arc<dyn ou_base_api::AuthResolver>,
            Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
            Arc::new(LocalCacheBackend::new(64)),
            &EnvSource::new(),
        );
        let mut hooks = PgHookRegistry::new();
        register_connection_and_credential_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
        );
        Ok(Self {
            pool: pool.clone(),
            app: build_router(Arc::new(state)),
            jwt,
            project,
            cloud,
            service: Arc::new(service),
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
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/openstack-project-notice/{route}"))
            .header("cookie", format!("user-token={}", self.jwt))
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
            "noticeId": notice.to_string(),
            "projectId": "os-proj-1",
            "channel": "Webhook",
            "address": WEBHOOK,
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
