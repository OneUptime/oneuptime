//! Live PostgreSQL + Valkey integration regression tests for Audit Round 3 Track 2 Wave 1B:
//! - `#16545` (`R3-T2-03`): Per-record RBAC on AI agent reset & live `ouca_` key minting,
//!   human-only enforcement across all 13 AI access routes, per-record `Update` on `/test`,
//!   per-member `skipped` in `/organization-agent-keys`, and immediate auth-cache invalidation
//!   on `reset-agent`.
//! - `#16547` (`R3-T2-05`): Systemic per-record Label & `Owned`-scope RBAC across OpenStack
//!   cloud & notice routes, `network-device/{id}/refresh`, network/host/site/latency summaries,
//!   and saved connection `test`/`read-now`/`add-devices` routes + saved `provider` locking.
//! - `#16548` (`R3-T2-06`): Exact Dashboard wire contracts across all 13 AI access routes,
//!   real `RunnerJob`-backed `/test` execution (including the amber verdict on a cloud agent's
//!   write path and the per-cluster `429` rate limit), `/logs` & `/insights` schemas with RBAC
//!   filtering.
//! - `#16549` (`R3-T2-07`): `POST /network-site-assignment-rule/{id}/run` and
//!   `POST /network-device-label-rule/{id}/run` honoring JSONB `criteria`, `isEnabled`,
//!   `reassignDevicesAlreadyInASite`, `sysName`/`dnsName`, priority & `createdAt` tie-breaks,
//!   `networkDeviceLabels`, strict `Label.projectId` scoping, and `PgService` audit logging.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_crypto::encrypt as encrypt_secret_value;
use ou_db_pg::testing::{fresh_pool, store_record};
use ou_db_pg::{
    AuditEmitter, AuditEvent, AuditUpdate, PermissionScope, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::live_clients::{LiveCloudConnectionClient, LiveControllerProber};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_resource_policy::cloud_catalog::{
    format_cloud_write_path, CloudWritePath, CloudWritePathProblem, CloudWritePathState,
};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "r3-t2-network-ai-pg-jwt-secret";
const ENC_SECRET: &str = "r3-t2-network-ai-pg-enc-secret";

#[derive(Default)]
pub(super) struct CapturingAuditEmitter {
    events: Mutex<Vec<AuditEvent>>,
    updates: Mutex<Vec<AuditUpdate>>,
}

impl CapturingAuditEmitter {
    fn snapshot(&self) -> Vec<AuditEvent> {
        self.events.lock().clone()
    }

    /// What each update of the record changed, by whom.
    pub(super) fn updates_of(&self, record_id: Uuid) -> Vec<AuditUpdate> {
        let mut updates = self.updates.lock().clone();
        updates.retain(|update| update.event.record_id == record_id.to_string());
        updates
    }
}

#[async_trait]
impl AuditEmitter for CapturingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.events.lock().push(event);
    }

    async fn record_update(&self, update: AuditUpdate) {
        self.events.lock().push(update.event.clone());
        self.updates.lock().push(update);
    }
}

pub(super) struct TestHarness {
    pub(super) app: Router,
    pub(super) resolver: Arc<InMemoryAuthResolver>,
    pub(super) cache: Arc<dyn CacheBackend>,
    pub(super) audit: Arc<CapturingAuditEmitter>,
}

pub(super) async fn build_harness(pool: PgPool, project_id: Uuid) -> TestResult<TestHarness> {
    build_harness_of(pool, project_id, false).await
}

/// [`build_harness`], of a server that bills its projects or of one that does not.
pub(super) async fn build_harness_of(
    pool: PgPool,
    project_id: Uuid,
    billing_enabled: bool,
) -> TestResult<TestHarness> {
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let audit = Arc::new(CapturingAuditEmitter::default());
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    ));

    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cfg = CoreDomainConfig {
        encryption_secret: ENC_SECRET.to_string(),
        billing_enabled,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(cfg, resolver.clone(), store);
    state.records = Some(pg_service);
    state.cloud_client = Arc::new(
        LiveCloudConnectionClient::new(pool.clone()).with_encryption_secrets(ENC_SECRET, None),
    );
    state.controller_prober = Arc::new(LiveControllerProber::new(pool.clone()));

    let cache: Arc<dyn CacheBackend> = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
            state = state.with_atomic_cache(valkey.clone());
            state.cache = Some(valkey.clone());
            valkey
        }
        _ => {
            let local = Arc::new(LocalCacheBackend::new(256));
            state.cache = Some(local.clone());
            local
        }
    };

    let app = build_router(Arc::new(state));
    Ok(TestHarness {
        app,
        resolver,
        cache,
        audit,
    })
}

pub(super) async fn seed_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked", "enableAi",
                                  "enableAutomaticIncidentInvestigation",
                                  "enableAutomaticAlertInvestigation")
           VALUES ($1, 1, $2, $3, false, true, true, true)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) async fn seed_user(pool: &PgPool, email: &str, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, $2, $3, $4, false, false)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) async fn seed_label(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
            VALUES ($1, 1, $2, $3, $4, '#3b82f6')"##,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("lbl-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) fn register_user(
    resolver: &InMemoryAuthResolver,
    project_id: Uuid,
    user_id: Uuid,
    permissions: Vec<UserPermission>,
) -> TestResult<String> {
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    resolver.set_user_global_permissions(
        uid.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        uid.clone(),
        pid,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: uid,
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    Ok(jwt)
}

pub(super) async fn post_user(
    app: &Router,
    path: &str,
    jwt: &str,
    project_id: Uuid,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api{path}"))
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

pub(super) async fn post_api_key(
    app: &Router,
    path: &str,
    api_key: Uuid,
    project_id: Uuid,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api{path}"))
        .header("apikey", api_key.to_string())
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

async fn seed_k8s_cluster_with_agent(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    ident: &str,
    label_id: Uuid,
    allow_writes: bool,
) -> TestResult<(Uuid, Uuid)> {
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster"
           ("_id", "version", "projectId", "name", "slug", "clusterIdentifier",
            "isArchived", "isAiInvestigationEnabled", "aiRemediationMode",
            "complianceSummaryDueAt")
           VALUES ($1, 1, $2, $3, $4, $5, false, true, 'RequireApproval', now())"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("k8s-{}", cluster_id.simple()))
    .bind(ident)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(cluster_id)
    .bind(label_id)
    .execute(pool)
    .await?;

    let agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent"
           ("_id", "version", "projectId", "kubernetesClusterId", "connectionStatus",
            "keyHash", "agentVersion", "lastAliveAt", "lastRegisteredAt", "posture")
           VALUES ($1, 1, $2, $3, 'connected', 'sha256:k8s-live-key', '1.4.0',
                   now(), now(), $4)"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({
        "clusterIdentifier": ident,
        "inCluster": true,
        "allowWrites": allow_writes,
        "kubectlVersion": "v1.31.2"
    }))
    .execute(pool)
    .await?;

    Ok((cluster_id, agent_id))
}

async fn seed_aws_org_and_accounts(
    pool: &PgPool,
    project_id: Uuid,
    label_a: Uuid,
    label_b: Uuid,
) -> TestResult<(Uuid, Uuid, Uuid, Uuid, Uuid)> {
    let conn_id = Uuid::new_v4();
    let enc_secrets = encrypt_secret_value("{}", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
           ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'AWS Org Conn', 'aws', true, $3, $4)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({
        "readScope": "organization",
        "authMethod": "aws-role",
        "roleArn": "arn:aws:iam::111111111111:role/OneUptimeReadRole"
    }))
    .bind(enc_secrets)
    .execute(pool)
    .await?;

    let acct_a = Uuid::new_v4();
    let acct_b = Uuid::new_v4();
    for (aid, aws_id, name, label_id) in [
        (acct_a, "111111111111", "AWS Mgmt Alpha", label_a),
        (acct_b, "222222222222", "AWS Prod Beta", label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudAccount"
               ("_id", "version", "projectId", "cloudConnectionId", "provider", "accountId",
                "name", "environment", "isAiInvestigationEnabled", "aiRemediationMode",
                "isAiLogReadEnabled")
               VALUES ($1, 1, $2, $3, 'aws', $4, $5, 'Production', true, 'RequireApproval', false)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(conn_id)
        .bind(aws_id)
        .bind(name)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(aid)
        .bind(label_id)
        .execute(pool)
        .await?;
    }

    let agent_a = Uuid::new_v4();
    let agent_b = Uuid::new_v4();
    for (ag_id, acct_id, aws_id) in [
        (agent_a, acct_a, "111111111111"),
        (agent_b, acct_b, "222222222222"),
    ] {
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent"
               ("_id", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier",
                "connectionStatus", "keyHash", "agentVersion", "lastAliveAt", "lastRegisteredAt",
                "posture")
               VALUES ($1, 1, $2, 'AwsAccount', $3, $4, 'connected', 'sha256:cloud-live-key',
                       '1.4.0', now(), now(), $5)"#,
        )
        .bind(ag_id)
        .bind(project_id)
        .bind(acct_id)
        .bind(aws_id)
        .bind(json!({
            "resourceType": "AwsAccount",
            "resourceIdentifier": aws_id,
            "allowWrites": true,
            "reachable": true,
            "writeTargets": [],
            "protectedTargets": []
        }))
        .execute(pool)
        .await?;
    }

    Ok((conn_id, acct_a, acct_b, agent_a, agent_b))
}

/// `#16545` (`R3-T2-03`): Human-only auth across all 13 AI access routes, per-record `Update`
/// RBAC on `/test`, `/reset-agent`, `/agent-key`, and `/organization-agent-keys` (`skipped`),
/// plus immediate auth-cache eviction on `reset-agent`.
#[tokio::test]
async fn r3_t2_03_ai_access_rbac_human_only_org_skip_and_cache_invalidation_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool, "AI RBAC Co").await?;
    let h = build_harness(pool.clone(), project_id).await?;

    let owner_id = seed_user(&pool, "owner@ai-rbac.test", "Owner").await?;
    let label_admin_id = seed_user(&pool, "label-admin@ai-rbac.test", "LabelAdmin").await?;
    let read_b_edit_a_id = seed_user(&pool, "read-b-edit-a@ai-rbac.test", "ReadBEditA").await?;
    let org_split_id = seed_user(&pool, "org-split@ai-rbac.test", "OrgSplit").await?;

    let label_a = seed_label(&pool, project_id, "Alpha").await?;
    let label_b = seed_label(&pool, project_id, "Beta").await?;

    let (cluster_a, k8s_agent_a) = seed_k8s_cluster_with_agent(
        &pool,
        project_id,
        "Cluster Alpha",
        "k8s-alpha",
        label_a,
        true,
    )
    .await?;
    let (cluster_b, k8s_agent_b) =
        seed_k8s_cluster_with_agent(&pool, project_id, "Cluster Beta", "k8s-beta", label_b, true)
            .await?;
    let (_conn_id, acct_a, acct_b, res_agent_a, res_agent_b) =
        seed_aws_org_and_accounts(&pool, project_id, label_a, label_b).await?;

    let owner_jwt = register_user(
        &h.resolver,
        project_id,
        owner_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    // ProjectAdmin whose record access is restricted to Label A (explicitly blocked on Label B).
    let label_admin_jwt = register_user(
        &h.resolver,
        project_id,
        label_admin_id,
        vec![
            UserPermission::allow("ProjectAdmin").with_labels([label_a.to_string()]),
            UserPermission::block("EditKubernetesCluster").with_labels([label_b.to_string()]),
            UserPermission::block("EditCloudResource").with_labels([label_b.to_string()]),
        ],
    )?;
    // Can READ both Label A and Label B, but can ONLY EDIT Label A.
    let read_b_edit_a_jwt = register_user(
        &h.resolver,
        project_id,
        read_b_edit_a_id,
        vec![
            UserPermission::allow("ReadKubernetesCluster")
                .with_labels([label_a.to_string(), label_b.to_string()]),
            UserPermission::allow("EditKubernetesCluster").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadCloudResource")
                .with_labels([label_a.to_string(), label_b.to_string()]),
            UserPermission::allow("EditCloudResource").with_labels([label_a.to_string()]),
        ],
    )?;
    // Admin who can READ both org accounts, EDIT Account A, and is BLOCKED from editing Account B.
    let org_split_jwt = register_user(
        &h.resolver,
        project_id,
        org_split_id,
        vec![
            UserPermission::allow("ProjectAdmin"),
            UserPermission::block("EditCloudResource").with_labels([label_b.to_string()]),
        ],
    )?;

    // Register a full ProjectOwner API key — MUST be refused on ALL 13 AI access routes.
    let api_key = Uuid::new_v4();
    h.resolver.add_project_api_key(
        api_key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Owner Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let k8s_body = json!({ "clusterId": cluster_a });
    let res_body = json!({ "resourceType": "AwsAccount", "resourceId": acct_a });
    for (path, body) in [
        ("/kubernetes-cluster/ai-access/status", &k8s_body),
        ("/kubernetes-cluster/ai-access/test", &k8s_body),
        ("/kubernetes-cluster/ai-access/reset-agent", &k8s_body),
        ("/kubernetes-cluster/ai-access/logs", &k8s_body),
        ("/kubernetes-cluster/ai-access/insights", &k8s_body),
        ("/resource-ai-access/status", &res_body),
        ("/resource-ai-access/test", &res_body),
        ("/resource-ai-access/reset-agent", &res_body),
        ("/resource-ai-access/agent-key", &res_body),
        ("/resource-ai-access/organization", &res_body),
        ("/resource-ai-access/organization-agent-keys", &res_body),
        ("/resource-ai-access/logs", &res_body),
        ("/resource-ai-access/insights", &res_body),
    ] {
        let (st, resp) = post_api_key(&h.app, path, api_key, project_id, body.clone()).await?;
        assert!(
            st == StatusCode::UNAUTHORIZED
                || st == StatusCode::FORBIDDEN
                || st == StatusCode::UNPROCESSABLE_ENTITY,
            "API key must be refused on {path}, got {st}: {resp}"
        );
    }

    // Read-on-B / Edit-only-on-A caller can read B's status, MUST be refused on B's /test.
    let (st, _) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/status",
        &read_b_edit_a_jwt,
        project_id,
        json!({ "clusterId": cluster_b }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/test",
        &read_b_edit_a_jwt,
        project_id,
        json!({ "clusterId": cluster_b }),
    )
    .await?;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::UNPROCESSABLE_ENTITY,
        "k8s /test must require per-record Update, got {st}: {resp}"
    );

    let (st, _) = post_user(
        &h.app,
        "/resource-ai-access/status",
        &read_b_edit_a_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_b }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = post_user(
        &h.app,
        "/resource-ai-access/test",
        &read_b_edit_a_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_b }),
    )
    .await?;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::UNPROCESSABLE_ENTITY,
        "resource /test must require per-record Update, got {st}: {resp}"
    );

    // Label-A-only ProjectAdmin MUST be refused on Cluster B reset, Account B reset, and Account B agent-key.
    for (path, body) in [
        (
            "/kubernetes-cluster/ai-access/reset-agent",
            json!({ "clusterId": cluster_b }),
        ),
        (
            "/resource-ai-access/reset-agent",
            json!({ "resourceType": "AwsAccount", "resourceId": acct_b }),
        ),
        (
            "/resource-ai-access/agent-key",
            json!({ "resourceType": "AwsAccount", "resourceId": acct_b }),
        ),
    ] {
        let (st, resp) = post_user(&h.app, path, &label_admin_jwt, project_id, body).await?;
        assert!(
            st == StatusCode::FORBIDDEN
                || st == StatusCode::NOT_FOUND
                || st == StatusCode::UNPROCESSABLE_ENTITY,
            "label-blocked admin must be refused on {path}, got {st}: {resp}"
        );
    }

    // Verify Cluster B & Account B agents were NOT modified.
    let (kb_status, kb_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "connectionStatus", "keyHash" FROM "KubernetesAiAgent" WHERE "_id" = $1"#,
    )
    .bind(k8s_agent_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kb_status, "connected");
    assert_eq!(kb_hash.as_deref(), Some("sha256:k8s-live-key"));

    let (rb_status, rb_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "connectionStatus", "keyHash" FROM "ResourceAiAgent" WHERE "_id" = $1"#,
    )
    .bind(res_agent_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rb_status, "connected");
    assert_eq!(rb_hash.as_deref(), Some("sha256:cloud-live-key"));

    // organization-agent-keys: mints key ONLY for editable Account A, SKIPS uneditable Account B!
    let (st, org_keys) = post_user(
        &h.app,
        "/resource-ai-access/organization-agent-keys",
        &org_split_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "org-agent-keys failed: {org_keys}");
    assert_eq!(org_keys["managementAccountId"], "111111111111");
    let keys = org_keys["keys"].as_array().ok_or("keys array missing")?;
    let skipped = org_keys["skipped"]
        .as_array()
        .ok_or("skipped array missing")?;
    assert_eq!(
        keys.len(),
        1,
        "only editable Account A gets a key: {keys:?}"
    );
    assert_eq!(keys[0]["cloudAccountId"], acct_a.to_string());
    assert!(keys[0]["agentKey"]
        .as_str()
        .is_some_and(|k| k.starts_with("ouca_")));
    assert_eq!(skipped.len(), 1, "uneditable Account B must be skipped");
    assert_eq!(skipped[0]["cloudAccountId"], acct_b.to_string());
    assert!(!skipped[0]["reason"].as_str().unwrap_or("").is_empty());

    // Account B must have ZERO keys persisted in PG.
    let acct_b_keys: Option<Value> =
        sqlx::query_scalar(r#"SELECT "aiAgentKeys" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(acct_b)
            .fetch_one(&pool)
            .await?;
    assert!(
        acct_b_keys.is_none(),
        "skipped Account B must not have aiAgentKeys persisted"
    );

    // Populate live agent auth cache keys, then reset both agents as owner -> verify immediate eviction!
    let k8s_cache_key = format!("k8s-ai-agent:auth:{k8s_agent_a}");
    let res_cache_key = format!("resource-ai-agent:auth:{res_agent_a}");
    h.cache
        .set(
            &k8s_cache_key,
            "cached-k8s-auth".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    h.cache
        .set(
            &res_cache_key,
            "cached-res-auth".to_string(),
            Duration::from_secs(60),
        )
        .await?;

    let (st, k8s_reset) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/reset-agent",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "k8s reset failed: {k8s_reset}");
    assert_eq!(k8s_reset["ok"], true);
    assert!(k8s_reset["message"].is_string());
    assert_eq!(k8s_reset["status"]["clusterId"], cluster_a.to_string());
    assert_eq!(
        h.cache.get(&k8s_cache_key).await?,
        None,
        "k8s agent auth cache must be evicted immediately on reset"
    );

    let (st, res_reset) = post_user(
        &h.app,
        "/resource-ai-access/reset-agent",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "resource reset failed: {res_reset}");
    assert_eq!(res_reset["ok"], true);
    assert!(res_reset["message"].is_string());
    assert_eq!(res_reset["status"]["resourceId"], acct_a.to_string());
    assert_eq!(
        h.cache.get(&res_cache_key).await?,
        None,
        "resource agent auth cache must be evicted immediately on reset"
    );

    // Verify DB keyHash nulled, connectionStatus disconnected, aiAgentKeys revoked, and audit events emitted.
    let (ka_status, ka_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "connectionStatus", "keyHash" FROM "KubernetesAiAgent" WHERE "_id" = $1"#,
    )
    .bind(k8s_agent_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ka_status, "disconnected");
    assert!(ka_hash.is_none());

    let (ra_status, ra_hash): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "connectionStatus", "keyHash" FROM "ResourceAiAgent" WHERE "_id" = $1"#,
    )
    .bind(res_agent_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ra_status, "disconnected");
    assert!(ra_hash.is_none());

    let acct_a_reset_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "aiAgentResetAt" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(acct_a)
            .fetch_one(&pool)
            .await?;
    assert!(acct_a_reset_at.is_some());

    // The audit log says who reset each agent and who made the account's key: the one column that
    // changed, named although only OneUptime writes it.
    let told: Vec<AuditUpdate> = [cluster_a, acct_a]
        .into_iter()
        .flat_map(|record| h.audit.updates_of(record))
        .collect();
    let entries: Vec<(&str, Option<String>, Vec<&str>)> = told
        .iter()
        .map(|entry| {
            let columns = entry.after.keys().map(String::as_str).collect();
            let who = entry.event.user_id.clone();
            (entry.event.table_name.as_str(), who, columns)
        })
        .collect();
    let owner = Some(owner_id.to_string());
    let key_maker = Some(org_split_id.to_string());
    assert_eq!(
        entries,
        [
            ("KubernetesCluster", owner.clone(), vec!["aiAgentResetAt"]),
            ("CloudAccount", key_maker, vec!["aiAgentKeys"]),
            ("CloudAccount", owner, vec!["aiAgentResetAt"]),
        ]
    );
    for entry in &told {
        assert_eq!(entry.event.tenant_id, Some(project_id.to_string()));
        assert!(entry.after.keys().eq(entry.include_columns.iter()));
        assert!(entry.before.values().all(Value::is_null), "{entry:?}");
        assert!(entry.after.values().all(|now| !now.is_null()), "{entry:?}");
    }
    Ok(())
}

/// Who made a stream key, who turned streaming on and off, and who ran a discovery scan is in the
/// audit log with what it changed, although only OneUptime writes those columns (#17283).
#[tokio::test]
async fn a_stream_and_a_discovery_run_are_told_with_who_asked_for_them_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Streams Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    let admin = seed_user(&pool, "admin@streams.test", "Admin").await?;
    let owner = vec![UserPermission::allow("ProjectOwner")];
    let jwt = register_user(&h.resolver, project, admin, owner)?;
    let [aws, azure, scan, probe, host] = [(); 5].map(|()| Uuid::new_v4());
    let connection = |id: Uuid, provider: &str| {
        json!({
            "_id": id, "version": 1, "projectId": project, "name": provider,
            "provider": provider, "isEnabled": true, "config": {},
            "secrets": encrypt_secret_value("{}", ENC_SECRET),
        })
    };
    let done = json!({
        "_id": scan, "version": 1, "projectId": project, "probeId": probe,
        "cidr": "10.0.0.0/24", "status": "Completed",
    });
    let its_probe = json!({
        "_id": probe, "version": 1, "projectId": project, "name": "Berlin", "slug": "berlin",
        "key": "berlin-key", "probeVersion": "18.8.0", "connectionStatus": "connected",
    });
    for (table, row) in [
        ("Probe", its_probe),
        ("CloudConnection", connection(aws, "aws")),
        ("CloudConnection", connection(azure, "azure")),
        ("NetworkDeviceDiscoveryScan", done),
    ] {
        store_record(&pool, table, row.as_object().ok_or("a row")?).await?;
    }

    let connection = |id: Uuid, action: &str| format!("/cloud-connection/{id}/{action}");
    for (path, body) in [
        (connection(aws, "stream-key"), json!({})),
        (connection(aws, "stop-streaming"), json!({})),
        (
            connection(azure, "start-streaming"),
            json!({ "hostSubscriptionId": host }),
        ),
        (connection(azure, "stop-streaming"), json!({})),
        (
            format!("/network-device-discovery-scan/{scan}/run"),
            json!({}),
        ),
    ] {
        let (status, answer) = post_user(&h.app, &path, &jwt, project, body).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }

    let told = |record: Uuid| -> Vec<(Map<String, Value>, Map<String, Value>)> {
        let updates = h.audit.updates_of(record);
        for update in &updates {
            assert_eq!(update.event.tenant_id, Some(project.to_string()));
            assert_eq!(update.event.user_id, Some(admin.to_string()));
            assert_eq!(update.event.actor_type, "User");
        }
        let changes = updates.into_iter();
        changes
            .map(|update| (update.before, update.after))
            .collect()
    };
    let columns = |row: &Map<String, Value>| row.keys().cloned().collect::<Vec<_>>();

    let key = ["streamKeyCreatedAt", "streamKeyHashes"];
    let of_aws = told(aws);
    let [(none, made), (held, stopped)] = of_aws.as_slice() else {
        return Err("a key made, and streaming stopped".into());
    };
    assert_eq!(columns(made), key);
    assert!(none.values().all(Value::is_null), "{none:?}");
    assert!(made.values().all(|value| !value.is_null()), "{made:?}");
    assert_eq!(held, made);
    assert_eq!(columns(stopped), key);
    assert!(stopped.values().all(Value::is_null), "{stopped:?}");

    let of_azure = told(azure);
    let [(none, on), (since, off)] = of_azure.as_slice() else {
        return Err("streaming turned on and off".into());
    };
    assert_eq!(columns(on), ["streamKeyCreatedAt", "streamState"]);
    assert!(none.values().all(Value::is_null), "{none:?}");
    assert_eq!(on["streamState"]["hostSubscriptionId"], host.to_string());
    assert_eq!(columns(off), ["streamKeyCreatedAt"]);
    assert_eq!(since["streamKeyCreatedAt"], on["streamKeyCreatedAt"]);
    assert_eq!(off["streamKeyCreatedAt"], Value::Null);

    let of_scan = told(scan);
    let [(before, after)] = of_scan.as_slice() else {
        return Err("a run asked for".into());
    };
    assert_eq!(columns(after), ["runRequestedAt", "status"]);
    assert_eq!(before["status"], "Completed");
    assert_eq!(after["status"], "Pending");
    assert_eq!(before["runRequestedAt"], Value::Null);
    assert!(after["runRequestedAt"].is_string(), "{after:?}");
    Ok(())
}

/// `#16547` (`R3-T2-05`): Per-record Label & `Owned` RBAC across OpenStack cloud & notice routes,
/// `network-device/{id}/refresh`, network/host/latency/site summaries, and saved connection
/// `test`/`read-now`/`add-devices` routes + locking saved `provider`.
#[tokio::test]
async fn r3_t2_05_per_record_rbac_openstack_network_inventory_and_connection_provider_lock_pg(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool, "Per-Record RBAC Co").await?;
    let h = build_harness(pool.clone(), project_id).await?;

    let owner_id = seed_user(&pool, "owner@rbac.test", "Owner").await?;
    let label_a_user_id = seed_user(&pool, "label-a@rbac.test", "LabelAUser").await?;
    let owned_user_id = seed_user(&pool, "owned@rbac.test", "OwnedUser").await?;
    let read_b_edit_a_dev_id = seed_user(&pool, "rbea@rbac.test", "ReadBEditADev").await?;
    let blocked_conn_admin_id = seed_user(&pool, "blocked-conn@rbac.test", "BlockedConn").await?;

    let label_a = seed_label(&pool, project_id, "TeamA").await?;
    let label_b = seed_label(&pool, project_id, "TeamB").await?;

    // Seed two OpenStackClouds (A = Label A & owned by owned_user, B = Label B) + two Notices.
    let os_a = Uuid::new_v4();
    let os_b = Uuid::new_v4();
    for (oid, name, lbl) in [(os_a, "OS Alpha", label_a), (os_b, "OS Beta", label_b)] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud"
               ("_id", "version", "projectId", "name", "slug", "collectionMethod",
                "endpointInterface", "collectionIntervalInMinutes", "collectionSettingsVersion",
                "isCredentialSet", "isArchived", "isAiInvestigationEnabled", "aiRemediationMode")
               VALUES ($1, 1, $2, $3, $4, 'server', 'public', 5, 1, true, false, false, 'Disabled')"#,
        )
        .bind(oid)
        .bind(project_id)
        .bind(name)
        .bind(format!("os-{}", oid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloudLabel" ("openStackCloudId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(oid)
        .bind(lbl)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OpenStackCloudOwnerUser" ("_id", "version", "projectId", "openStackCloudId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(os_a)
    .bind(owned_user_id)
    .execute(&pool)
    .await?;

    let notice_a = Uuid::new_v4();
    let notice_b = Uuid::new_v4();
    for (nid, cid, osp) in [(notice_a, os_a, "os-proj-a"), (notice_b, os_b, "os-proj-b")] {
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice"
               ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId",
                "email", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, 'ops@example.com', false)"#,
        )
        .bind(nid)
        .bind(project_id)
        .bind(cid)
        .bind(osp)
        .execute(&pool)
        .await?;
    }

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe"
           ("_id", "version", "key", "name", "slug", "probeVersion", "projectId",
            "isGlobalProbe", "connectionStatus")
           VALUES ($1, 1, 'probe-key', 'Probe 1', $2, '1.0.0', $3, false, 'connected')"#,
    )
    .bind(probe_id)
    .bind(format!("pr-{}", probe_id.simple()))
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed two NetworkDevices, two Monitors, two Hosts (both needing attention), Probe + MonitorProbe.
    let dev_a = Uuid::new_v4();
    let dev_b = Uuid::new_v4();
    for (did, name, host, lbl) in [
        (dev_a, "dev-alpha", "10.1.0.1", label_a),
        (dev_b, "dev-beta", "10.2.0.1", label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(did)
        .bind(project_id)
        .bind(name)
        .bind(format!("dev-{}", did.simple()))
        .bind(host)
        .bind(probe_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(did)
        .bind(lbl)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOwnerUser" ("_id", "version", "projectId", "networkDeviceId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(dev_a)
    .bind(owned_user_id)
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "MonitorStatus"
            ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
            VALUES ($1, 1, $2, 'Up', $3, '#00ff00', true, 1)"##,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("ms-{}", status_id.simple()))
    .execute(&pool)
    .await?;

    let mon_a = Uuid::new_v4();
    let mon_b = Uuid::new_v4();
    for (mid, name, did, lbl) in [
        (mon_a, "Mon Alpha", dev_a, label_a),
        (mon_b, "Mon Beta", dev_b, label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "version", "projectId", "name", "slug", "monitorType",
                "currentMonitorStatusId", "networkDeviceId")
               VALUES ($1, 1, $2, $3, $4, 'Ping', $5, $6)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("m-{}", mid.simple()))
        .bind(status_id)
        .bind(did)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(lbl)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorProbe"
               ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled", "lastMonitoringLog")
               VALUES ($1, 1, $2, $3, $4, true, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mid)
        .bind(probe_id)
        .bind(json!({ "10.0.0.1": { "responseTimeInMs": 12.5, "isOnline": true, "monitoredAt": "2026-01-01T00:00:00Z" } }))
        .execute(&pool)
        .await?;
    }

    let host_a = Uuid::new_v4();
    let host_b = Uuid::new_v4();
    for (hid, name, ident, lbl) in [
        (host_a, "host-alpha", "host-alpha.local", label_a),
        (host_b, "host-beta", "host-beta.local", label_b),
    ] {
        let cloud_id = if hid == host_a { os_a } else { os_b };
        let instance_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Host"
               ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
                "otelCollectorStatus", "lastSeenAt", "latestDiskPercent", "hostId",
                "openStackCloudId")
               VALUES ($1, 1, $2, $3, $4, $5, 'connected', now(), 96.0, $6, $7)"#,
        )
        .bind(hid)
        .bind(project_id)
        .bind(name)
        .bind(format!("h-{}", hid.simple()))
        .bind(ident)
        .bind(&instance_id)
        .bind(cloud_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1, $2)"#)
            .bind(hid)
            .bind(lbl)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId",
                "name", "regionName", "lastSeenAt")
               VALUES ($1, 1, $2, $3, 'Instance', $4, $5, 'RegionOne', now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cloud_id)
        .bind(&instance_id)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "HostOwnerUser" ("_id", "version", "projectId", "hostId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(host_a)
    .bind(owned_user_id)
    .execute(&pool)
    .await?;

    // Seed saved AWS CloudConnection, Esper DeviceManagementConnection, and Meraki NetworkControllerConnection.
    let cloud_conn_id = Uuid::new_v4();
    let dm_conn_id = Uuid::new_v4();
    let ctrl_conn_id = Uuid::new_v4();
    let enc_empty = encrypt_secret_value("{}", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
           ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Saved AWS', 'aws', true, '{}'::jsonb, $3)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .bind(&enc_empty)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection"
           ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Saved Esper', 'esper', true, '{}'::jsonb, $3)"#,
    )
    .bind(dm_conn_id)
    .bind(project_id)
    .bind(&enc_empty)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection"
           ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
           VALUES ($1, 1, $2, 'Saved Meraki', 'meraki', true, '{}'::jsonb, $3)"#,
    )
    .bind(ctrl_conn_id)
    .bind(project_id)
    .bind(&enc_empty)
    .execute(&pool)
    .await?;

    let owner_jwt = register_user(
        &h.resolver,
        project_id,
        owner_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    // What the pages about the network show besides the devices.
    let around_the_devices = || {
        [
            "ReadNetworkSite",
            "ReadNetworkEndpoint",
            "ReadNetworkDeviceLink",
            "ReadNetworkDeviceLinkRule",
            "ReadProjectMonitorStatus",
        ]
        .map(UserPermission::allow)
    };
    let label_a_jwt = register_user(
        &h.resolver,
        project_id,
        label_a_user_id,
        vec![
            UserPermission::allow("ReadOpenStackCloud").with_labels([label_a.to_string()]),
            UserPermission::allow("EditOpenStackCloud").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadNetworkDevice").with_labels([label_a.to_string()]),
            UserPermission::allow("EditNetworkDevice").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadProjectMonitor").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadMonitorProbe").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadProjectProbe"),
            UserPermission::allow("ReadHost").with_labels([label_a.to_string()]),
        ]
        .into_iter()
        .chain(around_the_devices())
        .collect(),
    )?;
    let owned_jwt = register_user(
        &h.resolver,
        project_id,
        owned_user_id,
        vec![
            UserPermission::allow("ReadOpenStackCloud").with_scope(PermissionScope::Owned),
            UserPermission::allow("EditOpenStackCloud").with_scope(PermissionScope::Owned),
            UserPermission::allow("ReadNetworkDevice").with_scope(PermissionScope::Owned),
            UserPermission::allow("EditNetworkDevice").with_scope(PermissionScope::Owned),
            UserPermission::allow("ReadHost").with_scope(PermissionScope::Owned),
        ]
        .into_iter()
        .chain(around_the_devices())
        .collect(),
    )?;
    let read_b_edit_a_dev_jwt = register_user(
        &h.resolver,
        project_id,
        read_b_edit_a_dev_id,
        vec![
            UserPermission::allow("ReadNetworkDevice")
                .with_labels([label_a.to_string(), label_b.to_string()]),
            UserPermission::allow("EditNetworkDevice").with_labels([label_a.to_string()]),
        ],
    )?;
    let blocked_conn_jwt = register_user(
        &h.resolver,
        project_id,
        blocked_conn_admin_id,
        vec![
            UserPermission::allow("ProjectAdmin"),
            UserPermission::block("CloudAdmin"),
            UserPermission::block("ProjectAdmin"),
        ],
    )?;

    // 1. OpenStack cloud & notice per-record Label & Owned RBAC!
    for (tag, jwt) in [("label_a", &label_a_jwt), ("owned", &owned_jwt)] {
        let (st, _) = post_user(
            &h.app,
            &format!("/openstack-resource/inventory-summary/{os_a}"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{tag} should read os_a");

        let (st, resp) = post_user(
            &h.app,
            &format!("/openstack-resource/inventory-summary/{os_b}"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "{tag} must not read os_b: {resp}"
        );

        let (st, resp) = post_user(
            &h.app,
            &format!("/openstack-resource/storage-pool-ceph-confirm/{os_b}"),
            jwt,
            project_id,
            json!({ "poolName": "rbd" }),
        )
        .await?;
        assert!(
            st == StatusCode::NOT_FOUND
                || st == StatusCode::FORBIDDEN
                || st == StatusCode::UNPROCESSABLE_ENTITY,
            "{tag} must not mutate os_b: {resp}"
        );

        let (st, resp) = post_user(
            &h.app,
            &format!("/openstack-project-notice/who-would-be-told/{os_b}"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "{tag} must not read os_b notices: {resp}"
        );

        let (st, resp) = post_user(
            &h.app,
            &format!("/openstack-project-notice/{notice_b}/preview"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "{tag} must not preview notice_b: {resp}"
        );

        let (st, resp) = post_user(
            &h.app,
            &format!("/openstack-project-notice/{notice_b}/turn-on"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert!(
            st == StatusCode::NOT_FOUND
                || st == StatusCode::FORBIDDEN
                || st == StatusCode::UNPROCESSABLE_ENTITY,
            "{tag} must not turn-on notice_b: {resp}"
        );

        // A host that the caller cannot read is none, and where it runs is not said.
        let (st, resp_a) = post_user(
            &h.app,
            &format!("/openstack-resource/placement-of-host/{host_a}"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            resp_a["placement"]["openStackCloudId"],
            os_a.to_string(),
            "{tag} should see placement of readable host_a: {resp_a}"
        );
        let (st, resp_b) = post_user(
            &h.app,
            &format!("/openstack-resource/placement-of-host/{host_b}"),
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "{tag} must not see where host_b runs: {resp_b}"
        );
    }

    // Owner CAN read placement of host_b (confirming the row exists and was hidden by RBAC).
    let (st, owner_place_b) = post_user(
        &h.app,
        &format!("/openstack-resource/placement-of-host/{host_b}"),
        &owner_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        owner_place_b["placement"]["openStackCloudId"],
        os_b.to_string()
    );

    // 2. network-device/{id}/refresh requires per-record Update (NOT Read)!
    let (st, _) = post_user(
        &h.app,
        &format!("/network-device/{dev_a}/refresh"),
        &read_b_edit_a_dev_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = post_user(
        &h.app,
        &format!("/network-device/{dev_b}/refresh"),
        &read_b_edit_a_dev_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::UNPROCESSABLE_ENTITY,
        "refresh on dev_b must be refused for read-only-on-B caller, got {st}: {resp}"
    );

    // 3. Network/Host/Latency summaries leak ZERO Label-B / unowned records!
    for (tag, jwt) in [("label_a", &label_a_jwt), ("owned", &owned_jwt)] {
        let (st, topo) = post_user(
            &h.app,
            "/network-device/topology",
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let nodes = topo["nodes"].as_array().ok_or("nodes missing")?;
        assert_eq!(nodes.len(), 1, "{tag} topology must only see dev_a: {topo}");
        assert_eq!(nodes[0]["id"], dev_a.to_string());

        let (st, summary) = post_user(
            &h.app,
            "/network-device/summary",
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(summary["totalDevices"], 1, "{tag} summary: {summary}");

        let (st, overview) = post_user(
            &h.app,
            "/network-device/overview",
            jwt,
            project_id,
            json!({}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(overview["fleet"]["total"], 1, "{tag} overview: {overview}");

        let (st, attn) =
            post_user(&h.app, "/host/needs-attention", jwt, project_id, json!({})).await?;
        assert_eq!(st, StatusCode::OK);
        let hosts = attn["hosts"].as_array().ok_or("hosts missing")?;
        assert_eq!(
            hosts.len(),
            1,
            "{tag} needs-attention must only see host_a: {attn}"
        );
        assert_eq!(hosts[0]["_id"], host_a.to_string());
    }

    // Latency matrix for label_a_jwt sees ONLY mon_a, never mon_b.
    let (st, matrix) = post_user(
        &h.app,
        "/network-device/latency-matrix",
        &label_a_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let mons = matrix["monitors"].as_array().ok_or("monitors missing")?;
    assert_eq!(
        mons.len(),
        1,
        "latency-matrix must only show mon_a: {matrix}"
    );
    assert_eq!(mons[0]["id"], mon_a.to_string());

    // 4. Saved connection provider locking (AWS saved connection cannot be coerced to Azure;
    //    Esper saved connection cannot be coerced to Intune) + RBAC refusal on blocked admin!
    let (st, cloud_resp) = post_user(
        &h.app,
        "/cloud-connection/test",
        &owner_jwt,
        project_id,
        json!({
            "connectionId": cloud_conn_id,
            "provider": "azure",
            "config": {},
            "secrets": {}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cloud test: {cloud_resp}");
    assert_eq!(
        cloud_resp["provider"], "aws",
        "saved AWS connection must stay locked to AWS, not Azure: {cloud_resp}"
    );
    assert_eq!(cloud_resp["status"], "fail");
    let cloud_msg = cloud_resp["message"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        cloud_msg.contains("aws") || cloud_msg.contains("role") || cloud_msg.contains("access key"),
        "saved AWS connection must report AWS validation error: {cloud_resp}"
    );
    assert!(
        !cloud_msg.contains("azure") && !cloud_msg.contains("tenant"),
        "saved AWS connection must not switch to Azure: {cloud_resp}"
    );

    let (st, dm_resp) = post_user(
        &h.app,
        "/device-management-connection/test",
        &owner_jwt,
        project_id,
        json!({
            "connectionId": dm_conn_id,
            "provider": "intune",
            "config": {},
            "secrets": {}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "dm test: {dm_resp}");
    assert_eq!(
        dm_resp["provider"], "esper",
        "saved Esper connection must stay locked to Esper, not Intune: {dm_resp}"
    );
    assert_eq!(dm_resp["status"], "fail");
    let dm_msg = dm_resp["message"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        dm_msg.contains("esper") || dm_msg.contains("tenant"),
        "saved Esper connection must report Esper validation error: {dm_resp}"
    );
    assert!(
        !dm_msg.contains("intune") && !dm_msg.contains("client id"),
        "saved Esper connection must not switch to Intune: {dm_resp}"
    );

    // Blocked admin is refused on saved connection test & read-now routes.
    for (path, body) in [
        (
            "/cloud-connection/test".to_string(),
            json!({ "connectionId": cloud_conn_id, "provider": "aws" }),
        ),
        (
            format!("/cloud-connection/{cloud_conn_id}/read-now"),
            json!({}),
        ),
        (
            format!("/device-management-connection/{dm_conn_id}/read-now"),
            json!({}),
        ),
        (
            format!("/network-controller-connection/{ctrl_conn_id}/read-now"),
            json!({}),
        ),
    ] {
        let (st, resp) = post_user(&h.app, &path, &blocked_conn_jwt, project_id, body).await?;
        assert!(
            st == StatusCode::FORBIDDEN
                || st == StatusCode::NOT_FOUND
                || st == StatusCode::UNPROCESSABLE_ENTITY,
            "blocked admin must be refused on {path}, got {st}: {resp}"
        );
    }
    Ok(())
}

/// `#16548` (`R3-T2-06`): Exact Dashboard wire contracts across all 13 AI access routes, real
/// `RunnerJob`-backed `/test` execution (including the amber verdict on a cloud agent's write path
/// and the per-cluster `429` rate limit), and `/logs` + `/insights` schemas with RBAC filtering.
#[tokio::test]
async fn r3_t2_06_ai_access_wire_contracts_real_runner_jobs_and_rate_limits_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool, "AI Contracts Co").await?;
    let h = build_harness(pool.clone(), project_id).await?;

    let owner_id = seed_user(&pool, "owner@ai-wire.test", "Owner").await?;
    let label_a_reader_id = seed_user(&pool, "reader@ai-wire.test", "ReaderA").await?;
    let label_a = seed_label(&pool, project_id, "PublicOps").await?;
    let label_b = seed_label(&pool, project_id, "SecretOps").await?;

    let owner_jwt = register_user(
        &h.resolver,
        project_id,
        owner_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let label_a_reader_jwt = register_user(
        &h.resolver,
        project_id,
        label_a_reader_id,
        vec![
            UserPermission::allow("ReadKubernetesCluster").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadCloudResource").with_labels([label_a.to_string()]),
            UserPermission::allow("ReadProjectIncident").with_labels([label_a.to_string()]),
        ],
    )?;

    // Configure an LLM provider so project AI gates pass.
    sqlx::query(
        r#"INSERT INTO "LlmProvider"
           ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("llm-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;

    let (cluster_id, k8s_agent_id) =
        seed_k8s_cluster_with_agent(&pool, project_id, "Prod K8s", "prod-k8s", label_a, true)
            .await?;
    let (_conn_id, acct_a, acct_b, _res_agent_a, _res_agent_b) =
        seed_aws_org_and_accounts(&pool, project_id, label_a, label_b).await?;

    // 1. K8s /status & Resource /status exact Dashboard contracts.
    let (st, k8s_status) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/status",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "k8s status: {k8s_status}");
    assert_eq!(k8s_status["clusterId"], cluster_id.to_string());
    assert_eq!(k8s_status["accessMethod"], "in_cluster");
    assert_eq!(k8s_status["runner"]["kind"], "ai_agent");
    assert_eq!(k8s_status["runner"]["isOnline"], true);
    assert_eq!(k8s_status["aiAgent"]["id"], k8s_agent_id.to_string());
    assert_eq!(k8s_status["aiAgent"]["isOnline"], true);
    assert_eq!(k8s_status["isInvestigationEnabled"], true);
    assert_eq!(k8s_status["isInvestigationReady"], true);
    assert_eq!(k8s_status["remediationMode"], "RequireApproval");
    assert_eq!(k8s_status["isRemediationReady"], true);
    assert!(k8s_status["automaticInvestigation"]["incidents"].is_boolean());
    assert!(k8s_status["automaticRemediation"]["incidents"].is_boolean());
    assert!(k8s_status["kubectlAllowlist"].is_array());
    assert!(k8s_status["evaluatedAt"].is_string());

    let (st, res_status) = post_user(
        &h.app,
        "/resource-ai-access/status",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "res status: {res_status}");
    assert_eq!(res_status["resourceType"], "AwsAccount");
    assert_eq!(res_status["resourceId"], acct_a.to_string());
    assert_eq!(res_status["isAiInvestigationEnabled"], true);
    assert_eq!(res_status["aiRemediationMode"], "RequireApproval");
    assert_eq!(res_status["agent"]["isOnline"], true);
    assert_eq!(res_status["agent"]["connectionStatus"], "connected");
    assert_eq!(res_status["isInvestigationReady"], true);
    assert_eq!(res_status["isRemediationReady"], true);

    // 2. Real RunnerJob-backed K8s /test + Resource /test: a cloud agent that cannot sign in as its
    // write role, then one that can (#18544).
    let worker_pool = pool.clone();
    let worker = tokio::spawn(async move {
        let mut write_paths = [
            CloudWritePath {
                state: CloudWritePathState::Unusable,
                problem: Some(CloudWritePathProblem::CannotSignIn),
            },
            CloudWritePath {
                state: CloudWritePathState::Usable,
                problem: None,
            },
        ]
        .map(format_cloud_write_path)
        .into_iter();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            let rows = sqlx::query(
                r#"SELECT "_id", "stepType", "payload" FROM "RunnerJob"
                   WHERE "projectId" = $1
                     AND "status" = 'Pending'
                     AND ("stepId" LIKE 'ai-access-test-%' OR "stepId" LIKE 'resource-ai-access-test-%')"#,
            )
            .bind(project_id)
            .fetch_all(&worker_pool)
            .await
            .unwrap_or_default();
            for row in rows {
                if let Ok(jid) = row.try_get::<Uuid, _>("_id") {
                    let step_type: String = row.try_get("stepType").unwrap_or_default();
                    let out = if step_type == "ResourceCommand" {
                        let write_path = write_paths.next().unwrap_or_default();
                        format!("{write_path}\nAccount: 111111111111")
                    } else {
                        "Client Version: v1.31.2".to_string()
                    };
                    let _ = sqlx::query(
                        r#"UPDATE "RunnerJob"
                           SET "status" = 'Completed',
                               "exitCode" = 0,
                               "output" = $2,
                               "completedAt" = now(),
                               "updatedAt" = now()
                           WHERE "_id" = $1"#,
                    )
                    .bind(jid)
                    .bind(out)
                    .execute(&worker_pool)
                    .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let (st, k8s_test) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/test",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "k8s test: {k8s_test}");
    assert_eq!(k8s_test["ok"], true);
    assert!(k8s_test["message"]
        .as_str()
        .unwrap_or("")
        .contains("kubectl"));
    let k8s_results = k8s_test["results"].as_array().ok_or("results missing")?;
    assert_eq!(k8s_results.len(), 2, "must run version + auth can-i");
    assert_eq!(k8s_results[0]["succeeded"], true);
    assert_eq!(k8s_results[0]["exitCode"], 0);
    assert_eq!(k8s_results[0]["output"], "Client Version: v1.31.2");
    assert_eq!(k8s_test["status"]["clusterId"], cluster_id.to_string());
    assert!(k8s_test["status"]["lastVerifiedAt"].is_string());

    let test_account = || {
        post_user(
            &h.app,
            "/resource-ai-access/test",
            &owner_jwt,
            project_id,
            json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
        )
    };
    let (st, res_test) = test_account().await?;
    assert_eq!(st, StatusCode::OK, "res test: {res_test}");
    assert_eq!(res_test["ok"], true);
    assert_eq!(res_test["writePathProblem"], "cannot-sign-in");
    let message = res_test["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("every change will fail: it could not sign in as its write role"),
        "{res_test}"
    );
    assert_eq!(
        res_test["results"][0]["output"], "Account: 111111111111",
        "{res_test}"
    );
    let (st, can_change) = test_account().await?;
    worker.abort();
    assert_eq!(st, StatusCode::OK, "res test: {can_change}");
    assert_eq!(can_change["ok"], true, "{can_change}");
    assert_eq!(can_change.get("writePathProblem"), None, "{can_change}");
    assert_eq!(
        can_change["results"][0]["output"], "Account: 111111111111",
        "{can_change}"
    );
    let res_results = res_test["results"]
        .as_array()
        .ok_or("res results missing")?;
    assert!(!res_results.is_empty());
    assert_eq!(res_results[0]["succeeded"], true);
    assert_eq!(res_results[0]["exitCode"], 0);
    assert_eq!(res_test["status"]["resourceId"], acct_a.to_string());
    assert!(res_test["status"]["aiAccessLastVerifiedAt"].is_string());

    // Per-cluster rate limit (3/min): we already ran 1 test (1 first-command row); insert 2 more -> 4th returns 429!
    for _ in 0..2 {
        sqlx::query(
            r#"INSERT INTO "RunnerJob"
               ("_id", "version", "projectId", "kubernetesClusterId", "origin", "stepId",
                "stepType", "status", "script", "timeoutInMs", "claimDeadlineAt",
                "runsOnGlobalRunner", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'AiInvestigation', $4, 'Kubectl', 'Completed', '',
                       30000, now() + interval '1 minute', false, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cluster_id)
        .bind(format!("ai-access-test-1-{owner_id}"))
        .execute(&pool)
        .await?;
    }
    let (st, rl_resp) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/test",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::TOO_MANY_REQUESTS,
        "4th test within 1 min must return 429: {rl_resp}"
    );

    // 3. Organization view & agent-key wire contracts.
    let (st, org_view) = post_user(
        &h.app,
        "/resource-ai-access/organization",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "org view: {org_view}");
    assert_eq!(org_view["isOrganization"], true);
    assert_eq!(org_view["managementAccountId"], "111111111111");
    assert_eq!(org_view["isTruncated"], false);
    let org_accounts = org_view["accounts"].as_array().ok_or("accounts missing")?;
    assert_eq!(org_accounts.len(), 2);
    assert_eq!(org_accounts[0]["cloudAccountId"], acct_a.to_string());
    assert_eq!(org_accounts[0]["isManagementAccount"], true);
    assert_eq!(org_accounts[0]["agent"], "connected");
    assert_eq!(org_accounts[1]["cloudAccountId"], acct_b.to_string());

    let (st, one_key) = post_user(
        &h.app,
        "/resource-ai-access/agent-key",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "agent-key: {one_key}");
    assert!(one_key["agentKey"]
        .as_str()
        .is_some_and(|k| k.starts_with("ouca_")));
    assert!(one_key["worksUntilConnectedBy"].is_string());

    // 4. Logs & Insights contracts: seed readable Incident A + secret Incident B + AIRuns + Suggestion + non-test RunnerJobs!
    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ($1, 1, $2, 'Investigating', $3, '#ef4444', 1)"##,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"##,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;

    let inc_pub = Uuid::new_v4();
    let inc_secret = Uuid::new_v4();
    for (iid, title, num, lbl) in [
        (inc_pub, "Pod CrashLoopBackOff", 101i32, label_a),
        (inc_secret, "Confidential Payroll Failure", 102i32, label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "slug", "incidentNumber",
                "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{}", iid.simple()))
        .bind(num)
        .bind(format!("INC-{num}"))
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(lbl)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
               VALUES ($1, $2)"#,
        )
        .bind(iid)
        .bind(cluster_id)
        .execute(&pool)
        .await?;
    }

    let run_pub = Uuid::new_v4();
    let run_secret = Uuid::new_v4();
    for (rid, iid, tldr) in [
        (run_pub, inc_pub, "OOMKilled container in checkout"),
        (run_secret, inc_secret, "TOP SECRET PAYROLL DB KEY"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "triggeredByIncidentId", "runType", "status",
                "analysisTldr", "attemptCount", "autoRetryCount", "codeFixRecommendation",
                "handedBackCount", "needsUserInput", "completedAt")
               VALUES ($1, 1, $2, $3, 'Investigation', 'Completed', $4, 1, 0, 'None', 0, false, now())"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(iid)
        .bind(tldr)
        .execute(&pool)
        .await?;
    }

    let sug_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", "version", "projectId", "kubernetesClusterId", "incidentId",
            "status", "executionMode", "suggestionType", "rationaleMarkdown",
            "autoResolveOnRecovery")
           VALUES ($1, 1, $2, $3, $4, 'Suggested', 'RequireApproval', 'KubernetesCommand',
                   'Restart deployment checkout', false)"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(inc_pub)
    .execute(&pool)
    .await?;

    // One real investigation job + one failed remediation job (non-test).
    for (origin, status, exit_code) in [
        ("AiInvestigation", "Completed", Some(0i32)),
        ("AiRemediation", "Failed", Some(1i32)),
    ] {
        sqlx::query(
            r#"INSERT INTO "RunnerJob"
               ("_id", "version", "projectId", "kubernetesClusterId", "origin", "stepId",
                "stepType", "status", "script", "timeoutInMs", "claimDeadlineAt",
                "runsOnGlobalRunner", "exitCode", "errorMessage", "payload", "completedAt")
               VALUES ($1, 1, $2, $3, $4, 'kubectl-1', 'Kubectl', $5, '', 30000,
                       now() + interval '1 minute', false, $6, 'forbidden',
                       '{"command":"kubectl get pods"}'::jsonb, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cluster_id)
        .bind(origin)
        .bind(status)
        .bind(exit_code)
        .execute(&pool)
        .await?;
    }

    // Owner sees full K8s /logs; commandCounts excludes the ai-access-test-* jobs!
    let (st, k8s_logs) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/logs",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "k8s logs: {k8s_logs}");
    assert_eq!(k8s_logs["clusterId"], cluster_id.to_string());
    assert_eq!(k8s_logs["commandCounts"]["investigation"], 1);
    assert_eq!(k8s_logs["commandCounts"]["remediation"], 1);
    assert_eq!(k8s_logs["investigations"].as_array().map(Vec::len), Some(2));
    assert_eq!(k8s_logs["fixes"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        k8s_logs["fixes"][0]["rationale"],
        "Restart deployment checkout"
    );

    // Label-A reader MUST NOT see Label-B private incident OR suggestion rationale!
    let (st, reader_logs) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/logs",
        &label_a_reader_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let serialized = reader_logs.to_string();
    assert!(
        !serialized.contains("TOP SECRET PAYROLL DB KEY")
            && !serialized.contains("Confidential Payroll Failure"),
        "private Label-B incident must not leak in /logs: {reader_logs}"
    );
    assert!(
        reader_logs["fixes"][0].get("rationale").is_none(),
        "unreadable suggestion rationale must be omitted for reader"
    );

    // K8s /insights & Resource /insights exact AiActivityInsights contract!
    let (st, k8s_insights) = post_user(
        &h.app,
        "/kubernetes-cluster/ai-access/insights",
        &owner_jwt,
        project_id,
        json!({ "clusterId": cluster_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "k8s insights: {k8s_insights}");
    assert_eq!(k8s_insights["windowInDays"], 30);
    assert!(k8s_insights["windowStart"].is_string());
    assert!(k8s_insights["generatedAt"].is_string());
    assert_eq!(k8s_insights["totals"]["commands"], 2);
    assert_eq!(k8s_insights["totals"]["failedCommands"], 1);
    assert_eq!(k8s_insights["trend"].as_array().map(Vec::len), Some(30));
    assert!(k8s_insights["fixOutcomes"]["total"].as_u64() >= Some(1));
    assert!(k8s_insights["problems"].is_array());
    assert!(k8s_insights["hotspots"].is_array());
    assert!(k8s_insights["preventiveInsights"].is_array());
    assert_eq!(
        k8s_insights["failedCommandList"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(!k8s_insights
        .to_string()
        .contains("Restart deployment checkout"));

    let (st, res_logs) = post_user(
        &h.app,
        "/resource-ai-access/logs",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "res logs: {res_logs}");
    assert_eq!(res_logs["resourceType"], "AwsAccount");
    assert_eq!(res_logs["resourceId"], acct_a.to_string());
    assert_eq!(res_logs["commandCounts"]["investigation"], 0);
    assert_eq!(res_logs["commandCounts"]["remediation"], 0);

    let (st, res_insights) = post_user(
        &h.app,
        "/resource-ai-access/insights",
        &owner_jwt,
        project_id,
        json!({ "resourceType": "AwsAccount", "resourceId": acct_a }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "res insights: {res_insights}");
    assert_eq!(res_insights["windowInDays"], 30);
    assert_eq!(res_insights["trend"].as_array().map(Vec::len), Some(30));
    Ok(())
}

/// The commands that failed on a cluster and on a cloud account, as AI > Insights lists them: a
/// Viewer reads that each failed and why, and what it ran only those who may read that of a
/// Runner job.
#[tokio::test]
async fn the_insights_tell_what_a_command_ran_to_those_who_may_read_it_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool, "Commands Co").await?;
    let h = build_harness(pool.clone(), project_id).await?;
    let label = seed_label(&pool, project_id, "Shop").await?;
    let (cluster, _) =
        seed_k8s_cluster_with_agent(&pool, project_id, "shop", "shop", label, true).await?;
    let (_, account, ..) = seed_aws_org_and_accounts(&pool, project_id, label, label).await?;
    // One keeps what it ran in its payload, the other in its script.
    let ran = ["kubectl get pods -n shop", "systemctl restart checkout"];
    for (cluster_id, account_id) in [(Some(cluster), None), (None, Some(account))] {
        for (payload, script) in [
            (Some(json!({ "displayCommand": ran[0] })), "exit 1"),
            (None, ran[1]),
        ] {
            sqlx::query(
                r#"INSERT INTO "RunnerJob"
                   ("_id", "version", "projectId", "kubernetesClusterId", "resourceId",
                    "resourceType", "origin", "stepId", "stepType", "status", "script",
                    "timeoutInMs", "claimDeadlineAt", "runsOnGlobalRunner", "exitCode",
                    "errorMessage", "payload", "completedAt")
                   VALUES ($1, 1, $2, $3, $4, CASE WHEN $4::uuid IS NULL THEN NULL ELSE 'AwsAccount' END,
                           'AiInvestigation', 'command', 'Bash', 'Failed', $5, 30000, now(), false,
                           1, 'Not allowed', $6, now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cluster_id)
            .bind(account_id)
            .bind(script)
            .bind(payload)
            .execute(&pool)
            .await?;
        }
    }

    let roles: [(&str, &[&str], &[&str]); 3] = [
        ("viewer", &["Viewer"], &[]),
        ("member", &["ProjectMember"], &ran),
        (
            "runbooks",
            &[
                "ReadKubernetesCluster",
                "ReadCloudResource",
                "ReadRunbookExecution",
            ],
            &ran,
        ),
    ];
    for (name, role, reads) in roles {
        let user = seed_user(&pool, &format!("{name}@example.com"), name).await?;
        let role = role
            .iter()
            .map(|permission| UserPermission::allow(*permission));
        let jwt = register_user(&h.resolver, project_id, user, role.collect())?;
        for (path, about) in [
            (
                "/kubernetes-cluster/ai-access/insights",
                json!({ "clusterId": cluster }),
            ),
            (
                "/resource-ai-access/insights",
                json!({ "resourceType": "AwsAccount", "resourceId": account }),
            ),
        ] {
            let (status, body) = post_user(&h.app, path, &jwt, project_id, about).await?;
            assert_eq!(status, StatusCode::OK, "{name} {path}: {body}");
            assert_eq!(body["totals"]["failedCommands"], 2, "{name} {path}: {body}");
            let failed = body["failedCommandList"].as_array().ok_or("no list")?;
            assert_eq!(failed.len(), 2, "{name} {path}: {body}");
            for command in failed {
                assert_eq!(command["exitCode"], 1, "{name} {path}: {body}");
                assert_eq!(
                    command["errorMessage"], "Not allowed",
                    "{name} {path}: {body}"
                );
                assert_eq!(
                    command["origin"], "AiInvestigation",
                    "{name} {path}: {body}"
                );
            }
            let mut told: Vec<&str> = failed
                .iter()
                .filter_map(|command| command["command"].as_str())
                .collect();
            told.sort_unstable();
            assert_eq!(told, reads, "{name} {path}: {body}");
        }
    }
    Ok(())
}

/// `#16549` (`R3-T2-07`): `POST /network-site-assignment-rule/{id}/run` and
/// `POST /network-device-label-rule/{id}/run` honor JSONB `criteria`, `isEnabled`,
/// `reassignDevicesAlreadyInASite`, `sysName`/`dnsName`, priority/`createdAt` tie-breaks,
/// `networkDeviceLabels`, strict `Label.projectId` scoping, and `PgService` audit logging.
#[tokio::test]
async fn r3_t2_07_network_site_assignment_and_label_rule_runners_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool, "Rules Co").await?;
    let other_project_id = seed_project(&pool, "Foreign Rules Co").await?;
    let h = build_harness(pool.clone(), project_id).await?;

    let owner_id = seed_user(&pool, "owner@rules.test", "RulesOwner").await?;
    let owner_jwt = register_user(
        &h.resolver,
        project_id,
        owner_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;

    let site_a = Uuid::new_v4();
    let site_b = Uuid::new_v4();
    for (sid, name) in [(site_a, "London DC"), (site_b, "Frankfurt DC")] {
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("site-{}", sid.simple()))
        .execute(&pool)
        .await?;
    }

    let match_label = seed_label(&pool, project_id, "CoreInfra").await?;
    let add_label = seed_label(&pool, project_id, "LondonTagged").await?;
    let foreign_label = seed_label(&pool, other_project_id, "ForeignTenantLabel").await?;

    let dev_match_free = Uuid::new_v4();
    let dev_match_assigned = Uuid::new_v4();
    let dev_non_match = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "sysName", "dnsName", "siteId")
           VALUES ($1, 1, $2, 'edge-lon-01', $3, '10.50.1.10', 'lon-core-rtr', 'lon-core.corp.local', NULL)"#,
    )
    .bind(dev_match_free)
    .bind(project_id)
    .bind(format!("d-{}", dev_match_free.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(dev_match_free)
    .bind(match_label)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "sysName", "dnsName", "siteId")
           VALUES ($1, 1, $2, 'edge-lon-02', $3, '10.50.1.20', 'lon-edge-sw', 'lon-edge.corp.local', $4)"#,
    )
    .bind(dev_match_assigned)
    .bind(project_id)
    .bind(format!("d-{}", dev_match_assigned.simple()))
    .bind(site_b)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "sysName", "dnsName", "siteId")
           VALUES ($1, 1, $2, 'db-nyc-01', $3, '192.168.99.5', 'nyc-db', 'nyc-db.corp.local', NULL)"#,
    )
    .bind(dev_non_match)
    .bind(project_id)
    .bind(format!("d-{}", dev_non_match.simple()))
    .execute(&pool)
    .await?;

    // 1. Modern criteria-only site rule (NULL legacy subnetCidr & hostnamePattern) + disabled higher-priority rule!
    let site_rule_id = Uuid::new_v4();
    let disabled_high_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule"
           ("_id", "version", "projectId", "siteId", "priority", "criteria")
           VALUES ($1, 1, $2, $3, 10, $4)"#,
    )
    .bind(site_rule_id)
    .bind(project_id)
    .bind(site_a)
    .bind(json!({
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [
            { "field": "hostnamePattern", "operator": "Contains", "value": "lon-" }
        ]
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule"
           ("_id", "version", "projectId", "siteId", "priority", "criteria")
           VALUES ($1, 1, $2, $3, 100, $4)"#,
    )
    .bind(disabled_high_rule_id)
    .bind(project_id)
    .bind(site_b)
    .bind(json!({
        "isEnabled": false,
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [
            { "field": "hostnamePattern", "operator": "Contains", "value": "lon-" }
        ]
    }))
    .execute(&pool)
    .await?;

    // Disabled site rule must be refused.
    let (st, resp) = post_user(
        &h.app,
        &format!("/network-site-assignment-rule/{disabled_high_rule_id}/run"),
        &owner_jwt,
        project_id,
        json!({ "reassignDevicesAlreadyInASite": false }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "disabled site rule: {resp}");

    // Run criteria-only rule with reassignDevicesAlreadyInASite = false:
    // - dev_match_free -> Site A
    // - dev_match_assigned -> stays Site B (skipped)
    // - dev_non_match -> stays NULL (NEVER corrupted!)
    let (st, run1) = post_user(
        &h.app,
        &format!("/network-site-assignment-rule/{site_rule_id}/run"),
        &owner_jwt,
        project_id,
        json!({ "reassignDevicesAlreadyInASite": false }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site rule run 1: {run1}");
    assert_eq!(run1["devicesEvaluated"], 3);
    assert_eq!(run1["devicesMatched"], 2);
    assert_eq!(run1["devicesAssigned"], 1);
    assert_eq!(run1["devicesSkippedAlreadyInAnotherSite"], 1);
    assert_eq!(run1["devicesClaimedByHigherPriorityRule"], 0);

    let site_of = |did: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<Uuid>>(
                r#"SELECT "siteId" FROM "NetworkDevice" WHERE "_id" = $1"#,
            )
            .bind(did)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(site_of(dev_match_free).await?, Some(site_a));
    assert_eq!(site_of(dev_match_assigned).await?, Some(site_b));
    assert_eq!(site_of(dev_non_match).await?, None);

    // Run again with reassignDevicesAlreadyInASite = true -> dev_match_assigned moves to Site A, dev_non_match STILL NULL!
    let (st, run2) = post_user(
        &h.app,
        &format!("/network-site-assignment-rule/{site_rule_id}/run"),
        &owner_jwt,
        project_id,
        json!({ "reassignDevicesAlreadyInASite": true }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site rule run 2: {run2}");
    assert_eq!(run2["devicesAssigned"], 1);
    assert_eq!(run2["devicesAlreadyInRuleSite"], 1);
    assert_eq!(site_of(dev_match_assigned).await?, Some(site_a));
    assert_eq!(site_of(dev_non_match).await?, None);

    // Equal-priority earlier createdAt tie-breaker claims matching device!
    let older_tie_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule"
           ("_id", "version", "projectId", "siteId", "priority", "subnetCidr", "createdAt")
           VALUES ($1, 1, $2, $3, 10, '10.50.1.0/24', $4)"#,
    )
    .bind(older_tie_rule_id)
    .bind(project_id)
    .bind(site_b)
    .bind(Utc::now() - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;

    sqlx::query(r#"UPDATE "NetworkDevice" SET "siteId" = NULL WHERE "_id" = $1"#)
        .bind(dev_match_free)
        .execute(&pool)
        .await?;
    let (st, run3) = post_user(
        &h.app,
        &format!("/network-site-assignment-rule/{site_rule_id}/run"),
        &owner_jwt,
        project_id,
        json!({ "reassignDevicesAlreadyInASite": false }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "site rule run 3: {run3}");
    assert_eq!(run3["devicesAlreadyInRuleSite"], 1);
    assert_eq!(run3["devicesClaimedByHigherPriorityRule"], 1);
    assert_eq!(run3["devicesAssigned"], 0);
    assert_eq!(site_of(dev_match_free).await?, None);

    // 2. Device label rule runner: disabled refusal, foreign-label rejection, criteria + networkDeviceLabels + audit!
    let disabled_lrule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRule" ("_id", "version", "projectId", "name", "isEnabled")
           VALUES ($1, 1, $2, 'Disabled Label Rule', false)"#,
    )
    .bind(disabled_lrule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (st, resp) = post_user(
        &h.app,
        &format!("/network-device-label-rule/{disabled_lrule}/run"),
        &owner_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "disabled label rule: {resp}");

    let foreign_only_lrule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRule" ("_id", "version", "projectId", "name", "isEnabled")
           VALUES ($1, 1, $2, 'Foreign Label Rule', true)"#,
    )
    .bind(foreign_only_lrule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRuleLabelToAdd" ("networkDeviceLabelRuleId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(foreign_only_lrule)
    .bind(foreign_label)
    .execute(&pool)
    .await?;
    let (st, resp) = post_user(
        &h.app,
        &format!("/network-device-label-rule/{foreign_only_lrule}/run"),
        &owner_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "foreign-project-only label rule must be refused: {resp}"
    );

    // Modern criteria-only label rule (NULL legacy patterns) referencing both in-project add_label
    // AND foreign_label: must match ONLY dev_match_free (via networkDeviceLabels + name criteria)
    // and attach ONLY add_label (never foreign_label, never dev_non_match)!
    let criteria_lrule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabelRule"
           ("_id", "version", "projectId", "name", "isEnabled", "criteria")
           VALUES ($1, 1, $2, 'London Core Tag', true, $3)"#,
    )
    .bind(criteria_lrule)
    .bind(project_id)
    .bind(json!({
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [
            { "field": "networkDeviceLabels", "operator": "HasAnyOf", "value": [match_label.to_string()] },
            { "field": "networkDeviceNamePattern", "operator": "Contains", "value": "edge-lon" }
        ]
    }))
    .execute(&pool)
    .await?;
    for lid in [add_label, foreign_label] {
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceLabelRuleLabelToAdd" ("networkDeviceLabelRuleId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(criteria_lrule)
        .bind(lid)
        .execute(&pool)
        .await?;
    }

    let (st, lrun) = post_user(
        &h.app,
        &format!("/network-device-label-rule/{criteria_lrule}/run"),
        &owner_jwt,
        project_id,
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "criteria label rule run: {lrun}");
    assert_eq!(lrun["devicesEvaluated"], 3);
    assert_eq!(lrun["devicesMatched"], 1);
    assert_eq!(lrun["devicesLabeled"], 1);
    assert_eq!(lrun["labelsAttached"], 1);

    let free_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "NetworkDeviceLabel" WHERE "networkDeviceId" = $1"#,
    )
    .bind(dev_match_free)
    .fetch_all(&pool)
    .await?;
    assert!(free_labels.contains(&add_label));
    assert!(free_labels.contains(&match_label));
    assert!(
        !free_labels.contains(&foreign_label),
        "foreign tenant label must NEVER be attached"
    );

    let non_match_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "NetworkDeviceLabel" WHERE "networkDeviceId" = $1"#,
    )
    .bind(dev_non_match)
    .fetch_all(&pool)
    .await?;
    assert!(
        non_match_labels.is_empty(),
        "non-matching device must NOT be labeled"
    );

    // Verify PgService audit logs were recorded for the rule-run updates attributed to owner_id!
    let events = h.audit.snapshot();
    let device_updates: Vec<&AuditEvent> = events
        .iter()
        .filter(|e| {
            e.table_name == "NetworkDevice"
                && e.operation == "update"
                && e.user_id.as_deref() == Some(&owner_id.to_string())
        })
        .collect();
    assert!(
        device_updates.len() >= 3,
        "site + label rule updates must emit PgService audit logs attributed to caller: {device_updates:?}"
    );
    Ok(())
}
