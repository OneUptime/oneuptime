//! End-to-End BaseAPI HTTP Security Matrix Integration Tests.
//!
//! Tests cross-tenant isolation, label-block vs label-grant precedence, owned-scope
//! grant-row team enforcement, viewer secret stripping, MCP read-only delegation,
//! Master API Key EditionPermissions + SCIM tighten-only rotation, unpaid/plan 402s,
//! SSO 406, unknown tenant 405, blocked project 403, and error envelopes across all
//! HTTP BaseAPI routes.
//!
//! The router's scenarios run twice: with the in-memory resolver told who is who, and with
//! `PgAuthResolver` reading the same identities from rows written as Node writes them
//! (projects, users, sessions, API keys and their permissions, teams, team members, team
//! permissions, labels, project SSO providers and the master API key).

use axum::body::Body;
use axum::Router;
use chrono::Utc;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::crypto_tokens::{JsonWebToken, SsoSignInClaims, TokenSigningKey};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    AuthClock, AuthResolver, BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, PgAuthResolver,
    PgAuthSettings, ProjectAuthState, SubscriptionPlan, UserSessionClaims,
};
use ou_cache::{CacheBackend as _, LocalCacheBackend};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InMemoryPgExecutor, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PermissionScope, PgHookRegistry, PgServiceConfig, PlanType, RbacEngine, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt as _;
use uuid::Uuid;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const P3_UNPAID: &str = "33333333-3333-4333-8333-333333333333";
const P4_FREE: &str = "44444444-4444-4444-8444-444444444444";
const U1: &str = "55555555-5555-4555-8555-555555555555";
const U2: &str = "5a5a5a5a-5a5a-4a5a-8a5a-5a5a5a5a5a5a";
const T1: &str = "66666666-6666-4666-8666-666666666666";
const T2: &str = "77777777-7777-4777-8777-777777777777";
const L1: &str = "88888888-8888-4888-8888-888888888888";
const L2: &str = "99999999-9999-4999-8999-999999999999";

/// What a scenario tells whoever answers who a request is, and asks of it: the in-memory
/// resolver, or `PgAuthResolver` over rows written as Node writes them.
#[async_trait::async_trait(?Send)]
trait Identities {
    /// The resolver, on a server with an Enterprise license or without.
    fn resolver(&self, enterprise: bool) -> Arc<dyn AuthResolver>;
    /// A project, as `project` describes it.
    async fn add_project(
        &self,
        project: ProjectAuthState,
    ) -> Result<(), Box<dyn std::error::Error>>;
    /// An API key of `project_id` holding `permissions`: the key.
    async fn add_api_key(
        &self,
        project_id: &str,
        name: &str,
        permissions: Vec<UserPermission>,
    ) -> Result<String, Box<dyn std::error::Error>>;
    /// The master API key, acting as `user_id`: the key.
    async fn set_master_api_key(&self, user_id: &str)
        -> Result<String, Box<dyn std::error::Error>>;
    /// `user_id`, a member of `project_id` on `teams` (on a team of its own when none),
    /// holding `permissions`.
    async fn add_member(
        &self,
        user_id: &str,
        project_id: &str,
        teams: &[&str],
        permissions: Vec<UserPermission>,
    ) -> Result<(), Box<dyn std::error::Error>>;
    /// An access token of a session of `user_id`'s.
    async fn session_token(
        &self,
        user_id: &str,
        is_master_admin: bool,
    ) -> Result<String, Box<dyn std::error::Error>>;
    /// `user_id` signed in to `project_id` with its SSO: the cookie that shows it, if one does.
    async fn sign_in_with_sso(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<String>, Box<dyn std::error::Error>>;
    /// An MCP delegation token for `user_id` in `project_id`.
    async fn mcp_delegation_token(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>>;
}

/// The in-memory resolver, told who is who (one with an Enterprise license, one without).
struct InMemory {
    licensed: Arc<InMemoryAuthResolver>,
    unlicensed: Arc<InMemoryAuthResolver>,
    projects_of: Mutex<HashMap<String, Vec<String>>>,
}

impl InMemory {
    fn new(jwt_secret: &str) -> Self {
        let unlicensed = Arc::new(InMemoryAuthResolver::new(jwt_secret));
        unlicensed.set_enterprise_edition(false);
        Self {
            licensed: Arc::new(InMemoryAuthResolver::new(jwt_secret)),
            unlicensed,
            projects_of: Mutex::new(HashMap::new()),
        }
    }

    fn both(&self) -> [&InMemoryAuthResolver; 2] {
        [&self.licensed, &self.unlicensed]
    }
}

#[async_trait::async_trait(?Send)]
impl Identities for InMemory {
    fn resolver(&self, enterprise: bool) -> Arc<dyn AuthResolver> {
        if enterprise {
            self.licensed.clone()
        } else {
            self.unlicensed.clone()
        }
    }

    async fn add_project(
        &self,
        project: ProjectAuthState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for resolver in self.both() {
            resolver.add_project(project.clone());
        }
        Ok(())
    }

    async fn add_api_key(
        &self,
        project_id: &str,
        name: &str,
        permissions: Vec<UserPermission>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let key = Uuid::new_v4();
        let api_key_id = Uuid::new_v4().to_string();
        for resolver in self.both() {
            resolver.add_project_api_key(
                key,
                project_id,
                api_key_id.clone(),
                name,
                UserTenantAccessPermission {
                    permissions: permissions.clone(),
                    is_sso_sign_in_awaited: false,
                },
                false,
            );
        }
        Ok(key.to_string())
    }

    async fn set_master_api_key(
        &self,
        user_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let key = Uuid::new_v4();
        for resolver in self.both() {
            resolver.set_master_api_key(key, Some(user_id.into()));
        }
        Ok(key.to_string())
    }

    async fn add_member(
        &self,
        user_id: &str,
        project_id: &str,
        teams: &[&str],
        permissions: Vec<UserPermission>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_ids = {
            let mut projects_of = self.projects_of.lock().map_err(|e| e.to_string())?;
            let projects = projects_of.entry(user_id.to_string()).or_default();
            projects.push(project_id.to_string());
            projects.clone()
        };
        for resolver in self.both() {
            resolver.set_user_global_permissions(
                user_id,
                UserGlobalAccessPermission {
                    project_ids: project_ids.clone(),
                    global_permissions: vec!["CurrentUser".into()],
                },
            );
            resolver.set_user_tenant_permissions(
                user_id,
                project_id,
                UserTenantAccessPermission {
                    permissions: permissions.clone(),
                    is_sso_sign_in_awaited: false,
                },
                teams.iter().map(|team| team.to_string()).collect(),
            );
        }
        Ok(())
    }

    async fn session_token(
        &self,
        user_id: &str,
        is_master_admin: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.licensed.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.into(),
            session_id: None,
            is_master_admin,
            exp: None,
        })?)
    }

    async fn sign_in_with_sso(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        for resolver in self.both() {
            resolver.mark_sso_satisfied(user_id, project_id);
        }
        Ok(None)
    }

    async fn mcp_delegation_token(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        for resolver in self.both() {
            resolver.add_mcp_token(
                "mcp-tok",
                ou_base_api::McpDelegationClaims {
                    user_id: user_id.into(),
                    project_id: project_id.into(),
                    grant_id: Uuid::new_v4().to_string(),
                    client_id: "c".into(),
                    client_name: "Claude".into(),
                    can_write: true,
                },
            );
        }
        Ok("mcp-tok".into())
    }
}

/// `ENCRYPTION_SECRET` of the server `OverPg` stands for.
const PG_SECRET: &str = concat!("matrix-", "pg-", "signing-", "value");

/// `SUBSCRIPTION_PLAN_*` of that server: each plan's monthly id is `plan_<name>_monthly`.
const PG_PLANS: [(&str, &str); 4] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,plan_free_monthly,plan_free_yearly,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,plan_growth_monthly,plan_growth_yearly,22,220,2,0",
    ),
    (
        "SUBSCRIPTION_PLAN_SCALE",
        "Scale,plan_scale_monthly,plan_scale_yearly,99,990,3,0",
    ),
    (
        "SUBSCRIPTION_PLAN_ENTERPRISE",
        "Enterprise,plan_enterprise_monthly,plan_enterprise_yearly,0,0,4,0",
    ),
];

/// `PgAuthResolver` (one on a server with an Enterprise license, one without), reading who is
/// who from rows written as Node writes them.
struct OverPg {
    pool: PgPool,
    licensed: Arc<PgAuthResolver>,
    unlicensed: Arc<PgAuthResolver>,
    /// The SSO provider of each project that asks for SSO.
    providers: Mutex<HashMap<String, String>>,
}

/// `PgAuthResolver` over `pool`, on a server with an Enterprise license or without.
fn pg_resolver(pool: &PgPool, enterprise_edition: bool) -> PgAuthResolver {
    PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(PG_SECRET.into()),
            previous_encryption_secret: None,
            billing_enabled: true,
            subscription_plans: SubscriptionPlan::from_env(
                PG_PLANS.map(|(name, value)| (name.to_string(), value.to_string())),
            ),
            mcp_oauth_enabled: true,
            enterprise_edition,
        },
        PG_SECRET.into(),
    )
}

impl OverPg {
    fn new(pool: &PgPool) -> Self {
        let resolver = |enterprise_edition: bool| {
            Arc::new(
                pg_resolver(pool, enterprise_edition)
                    .with_shared_cache(Arc::new(LocalCacheBackend::new(10_000))),
            )
        };
        Self {
            pool: pool.clone(),
            licensed: resolver(true),
            unlicensed: resolver(false),
            providers: Mutex::new(HashMap::new()),
        }
    }

    async fn ensure_user(&self, user_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
            VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1, false, false)
            ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn ensure_labels(
        &self,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<(), sqlx::Error> {
        for label_id in label_ids {
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ($1::uuid, 1, $2::uuid, $1, $1, '#000000')
                ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(label_id)
            .bind(project_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}

/// `plan_<name>_monthly`, for a plan the server defines.
fn plan_id(plan: PlanType) -> String {
    format!("plan_{}_monthly", format!("{plan:?}").to_lowercase())
}

fn scope_text(permission: &UserPermission) -> &'static str {
    match permission.scope {
        Some(PermissionScope::Owned) => "Owned",
        Some(PermissionScope::Labels) => "Labels",
        Some(PermissionScope::All) | None => "All",
    }
}

#[async_trait::async_trait(?Send)]
impl Identities for OverPg {
    fn resolver(&self, enterprise: bool) -> Arc<dyn AuthResolver> {
        if enterprise {
            self.licensed.clone()
        } else {
            self.unlicensed.clone()
        }
    }

    async fn add_project(
        &self,
        project: ProjectAuthState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked", "requireSsoForLogin",
                "paymentProviderPlanId", "paymentProviderSubscriptionStatus")
            VALUES ($1::uuid, 1, $1, $1, $2, $3, $4, $5)
            ON CONFLICT ("_id") DO UPDATE SET "isBlocked" = $2, "requireSsoForLogin" = $3,
                "paymentProviderPlanId" = $4, "paymentProviderSubscriptionStatus" = $5"#,
        )
        .bind(&project.project_id)
        .bind(project.is_blocked)
        .bind(project.requires_sso)
        .bind(project.current_plan.map(plan_id))
        .bind(if project.is_subscription_unpaid {
            "unpaid"
        } else {
            "active"
        })
        .execute(&self.pool)
        .await?;
        if project.requires_sso {
            let provider_id = Uuid::new_v4().to_string();
            sqlx::query(
                r#"INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description",
                    "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled")
                VALUES ($1::uuid, 1, $2::uuid, 'Okta', 'SAML', 'RSA-SHA256', 'SHA256',
                    'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true)"#,
            )
            .bind(&provider_id)
            .bind(&project.project_id)
            .execute(&self.pool)
            .await?;
            self.providers
                .lock()
                .map_err(|e| e.to_string())?
                .insert(project.project_id.clone(), provider_id);
        }
        Ok(())
    }

    async fn add_api_key(
        &self,
        project_id: &str,
        name: &str,
        permissions: Vec<UserPermission>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let key = Uuid::new_v4().to_string();
        let api_key_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
            VALUES ($1::uuid, 1, $2::uuid, $3, $1, now() + interval '1 year',
                encode(sha256(convert_to($4 || $5, 'UTF8')), 'hex'), true)"#,
        )
        .bind(&api_key_id)
        .bind(project_id)
        .bind(name)
        .bind(PG_SECRET)
        .bind(&key)
        .execute(&self.pool)
        .await?;
        for permission in permissions {
            self.ensure_labels(project_id, &permission.label_ids)
                .await?;
            let permission_id = Uuid::new_v4().to_string();
            sqlx::query(
                r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission", "isBlockPermission")
                VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5)"#,
            )
            .bind(&permission_id)
            .bind(&api_key_id)
            .bind(project_id)
            .bind(&permission.permission)
            .bind(permission.is_block_permission)
            .execute(&self.pool)
            .await?;
            for label_id in &permission.label_ids {
                sqlx::query(
                    r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
                )
                .bind(&permission_id)
                .bind(label_id)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(key)
    }

    async fn set_master_api_key(
        &self,
        user_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let key = Uuid::new_v4().to_string();
        self.ensure_user(user_id).await?;
        sqlx::query(r#"UPDATE "User" SET "isMasterAdmin" = true WHERE "_id" = $1::uuid"#)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true,
                "masterApiKey" = encode(sha256(convert_to($1 || $2, 'UTF8')), 'hex')"#,
        )
        .bind(PG_SECRET)
        .bind(&key)
        .execute(&self.pool)
        .await?;
        Ok(key)
    }

    async fn add_member(
        &self,
        user_id: &str,
        project_id: &str,
        teams: &[&str],
        permissions: Vec<UserPermission>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.ensure_user(user_id).await?;
        let own_team = Uuid::new_v4().to_string();
        let teams: Vec<&str> = if teams.is_empty() {
            vec![own_team.as_str()]
        } else {
            teams.to_vec()
        };
        for team_id in &teams {
            let name = permissions
                .iter()
                .find(|permission| permission.team_id.as_deref() == Some(*team_id))
                .and_then(|permission| permission.team_name.clone())
                .unwrap_or_else(|| format!("Team {team_id}"));
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                VALUES ($1::uuid, 1, $2::uuid, $3, $1) ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(team_id)
            .bind(project_id)
            .bind(name)
            .execute(&self.pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(project_id)
            .bind(team_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        }
        for permission in permissions {
            self.ensure_labels(project_id, &permission.label_ids)
                .await?;
            let permission_id = Uuid::new_v4().to_string();
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
                VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5, $6)"#,
            )
            .bind(&permission_id)
            .bind(project_id)
            .bind(permission.team_id.as_deref().unwrap_or(teams[0]))
            .bind(&permission.permission)
            .bind(permission.is_block_permission)
            .bind(scope_text(&permission))
            .execute(&self.pool)
            .await?;
            for label_id in &permission.label_ids {
                sqlx::query(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
                )
                .bind(&permission_id)
                .bind(label_id)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    async fn session_token(
        &self,
        user_id: &str,
        is_master_admin: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.ensure_user(user_id).await?;
        let session_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
            VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
        )
        .bind(&session_id)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(sign_session_token(
            PG_SECRET,
            &SessionTokenFields {
                user_id: user_id.into(),
                email: format!("{user_id}@example.com"),
                name: "Someone".into(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id,
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        ))
    }

    async fn sign_in_with_sso(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let provider_id = self
            .providers
            .lock()
            .map_err(|e| e.to_string())?
            .get(project_id)
            .cloned()
            .ok_or("the project asks for no SSO")?;
        let token = JsonWebToken::sign_sso_token(
            &TokenSigningKey::from_encryption_secret(Some(PG_SECRET)),
            &SsoSignInClaims {
                user_id: user_id.into(),
                project_id: Some(project_id.into()),
                name: "Someone".into(),
                email: format!("{user_id}@example.com"),
                is_master_admin: false,
                is_general_login: false,
                sso_provider_id: Some(provider_id),
                sso_provider_type: Some("ProjectSSO".into()),
            },
            None,
            None,
        )?;
        Ok(Some(format!("sso-{project_id}={token}")))
    }

    /// A token this resolver reads is one Node signed for a grant it keeps, which no scenario
    /// needs: the request carrying one is refused before it is read.
    async fn mcp_delegation_token(
        &self,
        _user_id: &str,
        _project_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok("v1.unread".into())
    }
}

/// The router, over `exec`'s rows, asking `resolver` who a request is.
fn router_over(exec: &Arc<InMemoryPgExecutor>, resolver: Arc<dyn AuthResolver>) -> Router {
    BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: resolver,
        service_config: PgServiceConfig::default(),
        markdown_files_resolver: Some(Arc::new(FailingMarkdownResolver)),
        mount_prefix: "/api".to_string(),
    })
}

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        b = b.header(k, v);
    }
    let payload = match body {
        Some(v) => Body::from(serde_json::to_vec(&v)?),
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(payload)?).await?;
    let status = resp.status();
    // Every answer is kept by nothing (`NoStoreByDefault`); a record-ownership answer says so
    // itself, in more words (`Response.setNoCacheHeaders`).
    let kept_by_nothing = if uri.ends_with("/record-ownership") && status == StatusCode::OK {
        "no-store, no-cache, must-revalidate"
    } else {
        "no-store"
    };
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some(kept_by_nothing)
    );
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = serde_json::from_slice(&bytes)?;
    Ok((status, val))
}

#[tokio::test]
async fn http_security_matrix_cross_tenant_labels_owned_billing_edition_and_auth_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    security_matrix(&InMemory::new("matrix-secret")).await
}

/// The labels a test's records name, `project`'s own: Rust CRUD, as Node's, refuses a label of
/// no project or another.
fn seed_labels(
    exec: &InMemoryPgExecutor,
    project: &str,
    labels: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    for label in labels {
        let row = json!({"_id": label, "projectId": project, "name": label});
        exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
    }
    Ok(())
}

async fn security_matrix(ids: &dyn Identities) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    seed_labels(&exec, P1, &[L1, L2])?;

    for (pid, plan, unpaid, sso) in [
        (P1, PlanType::Enterprise, false, false),
        (P2, PlanType::Enterprise, false, false),
        (P3_UNPAID, PlanType::Enterprise, true, false),
        (P4_FREE, PlanType::Free, false, false),
    ] {
        ids.add_project(ProjectAuthState {
            project_id: pid.into(),
            is_blocked: false,
            current_plan: Some(plan),
            is_subscription_unpaid: unpaid,
            requires_sso: sso,
        })
        .await?;
    }

    let kms = ids.set_master_api_key(U1).await?;
    let owner = || vec![UserPermission::allow("ProjectOwner")];
    let k1s = ids.add_api_key(P1, "Test Key", owner()).await?;
    let k2s = ids.add_api_key(P2, "Test Key", owner()).await?;
    let k_unpaid = ids.add_api_key(P3_UNPAID, "Test Key", owner()).await?;
    let k_free = ids.add_api_key(P4_FREE, "Test Key", owner()).await?;
    let kvs = ids
        .add_api_key(P1, "Test Key", vec![UserPermission::allow("Viewer")])
        .await?;
    let kls = ids
        .add_api_key(
            P1,
            "Test Key",
            vec![
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
                UserPermission::block("ReadProjectIncident").with_labels([L2]),
            ],
        )
        .await?;

    // User U1 belongs to T1 & T2, but Owned grant is ONLY on T1!
    ids.add_member(
        U1,
        P1,
        &[T1, T2],
        vec![UserPermission::allow("ReadProjectIncident")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("TeamOne"))],
    )
    .await?;

    let app = router_over(&exec, ids.resolver(true));

    // 1. Cross-tenant isolation via HTTP: P1 creates incident; P2 gets 404 on get-item, 0 on list, 404 on update & delete!
    let (st, inc1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"title": "P1 Secret Outage", "labels": [L1]}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let inc1_id = inc1["_id"].as_str().ok_or("inc1_id")?.to_string();

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{inc1_id}/get-item"),
        &[("apikey", &k2s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, p2_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k2s)],
        Some(json!({"query": {"projectId": P1}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p2_list["count"], json!(0));

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{inc1_id}"),
        &[("apikey", &k2s)],
        Some(json!({"data": {"title": "Cross-Tenant Hack"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{inc1_id}"),
        &[("apikey", &k2s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Label-block overrides label-grant via HTTP
    let (_, inc_blocked) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"title": "Restricted L1+L2", "labels": [L1, L2]}})),
    )
    .await?;
    let blocked_id = inc_blocked["_id"].as_str().ok_or("bid")?.to_string();

    let (st, lbl_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &kls)],
        Some(json!({"skipCount": false, "countUpTo": 50, "offset": "0", "limit": "50"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lbl_list["count"], json!(1));
    assert_eq!(lbl_list["data"][0]["_id"], json!(inc1_id));

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{blocked_id}/get-item"),
        &[("apikey", &kls)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Owned-scope grant-row team isolation via HTTP JWT
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": inc1_id, "teamId": T1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": blocked_id, "teamId": T2})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let jwt = ids.session_token(U1, false).await?;
    let bearer = format!("Bearer {jwt}");
    let (st, owned_list) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("authorization", &bearer), ("tenantid", P1)],
        Some(json!({"skipCount": true, "readableColumnsOnly": "true"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(owned_list["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(owned_list["data"][0]["_id"], json!(inc1_id));

    // 4. Viewer secret stripping & explicit secret select refusal (422)
    let (_, repo) = req_json(
        &app,
        Method::POST,
        "/api/code-repository",
        &[("apikey", &k1s)],
        Some(json!({"data": {"name": "core", "secretToken": "ghp_very_secret"}})),
    )
    .await?;
    let repo_id = repo["_id"].as_str().ok_or("rid")?.to_string();

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/code-repository/{repo_id}/get-item"),
        &[("apikey", &kvs)],
        Some(json!({"select": {"name": true, "secretToken": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, stripped) = req_json(
        &app,
        Method::POST,
        &format!("/api/code-repository/{repo_id}/get-item"),
        &[("apikey", &kvs)],
        Some(json!({"select": {"name": true, "secretToken": true}, "readableColumnsOnly": true})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stripped["name"], json!("core"));
    assert!(stripped.get("secretToken").is_none());

    // 5. Billing unpaid (402) & Plan gate (402) & Master API Key EditionPermissions + SCIM tighten-only rotation!
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k_unpaid)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/project-sso",
        &[("apikey", &k_free)],
        Some(json!({"data": {"name": "Okta"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    // Master API Key creates ProjectSCIM while Enterprise Edition is ON
    let (st, scim) = req_json(
        &app,
        Method::POST,
        "/api/project-scim",
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Okta SCIM", "bearerToken": "11111111111111111111111111111111"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let scim_id = scim["_id"].as_str().ok_or("sid")?.to_string();

    // Disable Enterprise license: Master API Key CANNOT create new SCIM (402),
    // CANNOT change SCIM name (402), CAN rotate bearerToken (>=32 chars) (200)!
    let app = router_over(&exec, ids.resolver(false));
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/project-scim",
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Another"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/project-scim/{scim_id}"),
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"name": "Renamed"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/project-scim/{scim_id}"),
        &[("apikey", &kms), ("tenantid", P1)],
        Some(json!({"data": {"bearerToken": "22222222222222222222222222222222"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 6. Auth & body validation errors across every BaseAPI handler
    let bad_key = [("apikey", "not-a-uuid")];
    for (method, path) in [
        (Method::POST, "/api/incident"),
        (Method::POST, "/api/incident/get-list"),
        (Method::POST, "/api/incident/count"),
        (Method::POST, "/api/incident/count-by-group"),
        (Method::GET, &format!("/api/incident/{inc1_id}/get-item")),
        (Method::PUT, &format!("/api/incident/{inc1_id}")),
        (Method::DELETE, &format!("/api/incident/{inc1_id}")),
        (
            Method::GET,
            &format!("/api/incident/{inc1_id}/markdown-files"),
        ),
        (Method::POST, "/api/incident/record-ownership"),
        (
            Method::POST,
            &format!("/api/status-page-group/{inc1_id}/move"),
        ),
    ] {
        let (st, err_body) = req_json(&app, method, path, &bad_key, Some(json!({}))).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "failed on {path}");
        // ProjectMiddleware hands what it refuses a key for to next(err).
        assert_eq!(err_body["error"], json!("Invalid API Key"));
    }

    // Invalid wire payload (out-of-range Port) & null JSON body & body countUpTo=null
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k1s)],
        Some(json!({"data": {"port": {"_type": "Port", "value": 99999}}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(Value::Null),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(json!({"countUpTo": null})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k1s)],
        Some(json!({"countUpTo": true})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}

// ============================================================================
// Granular Auth & Router Edge-Case / Error-Envelope / CSV / Resolver Matrix
// ============================================================================

async fn req_raw(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    raw_body: &'static [u8],
) -> Result<(StatusCode, http::HeaderMap, String), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        b = b.header(k, v);
    }
    let req = b.body(Body::from(raw_body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, hdrs, String::from_utf8(bytes.to_vec())?))
}

/// Hands out no picture: each read of one fails.
#[derive(Debug)]
pub(crate) struct FailingMarkdownResolver;

#[async_trait::async_trait]
impl ou_base_api::MarkdownFilesResolver for FailingMarkdownResolver {
    async fn markdown_custom_fields(
        &self,
        _definitions: &'static str,
        _project_id: Uuid,
    ) -> Result<Vec<String>, DbError> {
        Err(DbError::TooManyRequests("rate limited".to_string()))
    }

    async fn hand_out(
        &self,
        _references: Vec<ou_base_api::MarkdownFileReference>,
        _project_id: Uuid,
        _props: &ou_db_pg::InteractionProps,
    ) -> Result<ou_base_api::MarkdownFiles, DbError> {
        Err(DbError::TooManyRequests("rate limited".to_string()))
    }
}

#[tokio::test]
async fn auth_edge_cases_cookies_request_id_missing_projects_and_multi_tenant_sso(
) -> Result<(), Box<dyn std::error::Error>> {
    use http::{HeaderMap, HeaderValue};
    use ou_base_api::{
        authenticate_request, extract_cookie_value, AuthRequestInput, AuthResolver as _,
        McpDelegationClaims,
    };

    // Empty cookie value (there, and empty, as cookie-parser reads it) & missing cookie
    let mut h = HeaderMap::new();
    h.insert("cookie", HeaderValue::from_static("user-token=; other=abc"));
    assert_eq!(extract_cookie_value(&h, "user-token"), Some(String::new()));
    assert_eq!(extract_cookie_value(&h, "missing"), None);

    let resolver = InMemoryAuthResolver::new("auth-edge-jwt-secret");
    // Default is_user_blocked is false; is_enterprise_edition reflects flag
    assert!(!resolver.is_user_blocked(U1).await?);

    // Non-enterprise edition flag
    let non_ent = InMemoryAuthResolver::new("non-ent-secret");
    non_ent.set_enterprise_edition(false);
    assert!(!non_ent.is_enterprise_edition().await);

    // Invalid x-request-id (contains spaces/exclamation) is ignored (request_id = None)
    let mut bad_req_id_headers = HeaderMap::new();
    bad_req_id_headers.insert("x-request-id", HeaderValue::from_static("invalid id!!!"));
    let pub_props = authenticate_request(
        &non_ent,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: bad_req_id_headers,
            body: None,
        },
    )
    .await?;
    assert_eq!(pub_props.request_id, None);
    assert!(!pub_props.is_enterprise_edition);

    // MCP delegation pointing to a project that cannot be found: not blocked, so the membership
    // check answers (Node: "You are no longer a member ...", 401), never 405.
    let missing_proj = Uuid::new_v4().to_string();
    resolver.add_mcp_token(
        "mcp-missing-proj",
        McpDelegationClaims {
            user_id: U1.to_string(),
            project_id: missing_proj.clone(),
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "TestMCP".to_string(),
            can_write: false,
        },
    );
    let mut mcp_h = HeaderMap::new();
    mcp_h.insert(
        "x-oneuptime-mcp-delegation",
        HeaderValue::from_static("mcp-missing-proj"),
    );
    let mcp_err = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: mcp_h,
            body: None,
        },
    )
    .await;
    let mcp_err = mcp_err
        .err()
        .ok_or("an MCP client of a missing project was let in")?;
    assert_eq!(mcp_err.http_status(), 401);
    assert_eq!(
        mcp_err.to_string(),
        "You are no longer a member of the project this MCP client is connected to."
    );

    // Project API key whose project cannot be found (or was deleted) must be rejected.
    let orphan_key = Uuid::new_v4();
    resolver.add_project_api_key(
        orphan_key,
        missing_proj.clone(),
        orphan_key.to_string(),
        "Orphan",
        UserTenantAccessPermission::default(),
        false,
    );
    let mut ak_h = HeaderMap::new();
    ak_h.insert("apikey", HeaderValue::from_str(&orphan_key.to_string())?);
    let ak_err = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: ak_h,
            body: None,
        },
    )
    .await
    .err()
    .ok_or("an API key of a missing project was let in")?;
    assert_eq!(ak_err.http_status(), 405);
    assert_eq!(ak_err.to_string(), "Invalid tenantId");

    // User JWT with valid project where user has NO tenant permissions row, and tenantless non-MT request
    let p_blocked = Uuid::new_v4().to_string();
    let p_sso = Uuid::new_v4().to_string();
    let p_ok = Uuid::new_v4().to_string();
    resolver.add_project(ProjectAuthState {
        project_id: P1.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_blocked.clone(),
        is_blocked: true,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_sso.clone(),
        is_blocked: false,
        requires_sso: true,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
    });
    resolver.add_project(ProjectAuthState {
        project_id: p_ok.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let jwt_u1 = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: U1.to_string(),
        session_id: Some("sess-1".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    resolver.set_user_global_permissions(
        U1,
        UserGlobalAccessPermission {
            project_ids: vec![missing_proj, p_blocked.clone(), p_sso.clone(), p_ok.clone()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        U1,
        &p_ok,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![],
    );

    // Single tenant P1 where user has no tenant perms entry
    let bearer_hdr = format!("Bearer {jwt_u1}");
    let mut h_p1 = HeaderMap::new();
    h_p1.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    h_p1.insert("tenantid", HeaderValue::from_static(P1));
    let p1_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_p1,
            body: None,
        },
    )
    .await?;
    assert!(p1_props.user_tenant_access_permission.is_empty());

    // Multi-tenant JWT exercises missing project skip, blocked project skip, SSO awaited marker, and active project perms
    let mut h_mt = HeaderMap::new();
    h_mt.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    h_mt.insert("is-multi-tenant-query", HeaderValue::from_static("true"));
    let mt_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_mt,
            body: None,
        },
    )
    .await?;
    assert!(mt_props
        .user_tenant_access_permission
        .get(&p_sso)
        .is_some_and(|t| t.is_sso_sign_in_awaited));
    assert!(mt_props.user_tenant_access_permission.contains_key(&p_ok));
    assert!(!mt_props
        .user_tenant_access_permission
        .contains_key(&p_blocked));

    // Authenticated non-master-admin without tenant or multi-tenant header loads global perms only
    let mut h_plain = HeaderMap::new();
    h_plain.insert("authorization", HeaderValue::from_str(&bearer_hdr)?);
    let plain_props = authenticate_request(
        &resolver,
        &AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: h_plain,
            body: None,
        },
    )
    .await?;
    assert!(plain_props.user_global_access_permission.is_some());
    assert!(plain_props.tenant_id.is_none());
    Ok(())
}

#[tokio::test]
async fn router_bad_json_retry_after_string_pagination_csv_and_service_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    router_edges(&InMemory::new("router-edge-jwt")).await
}

async fn router_edges(ids: &dyn Identities) -> Result<(), Box<dyn std::error::Error>> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    ids.add_project(ProjectAuthState {
        project_id: P1.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    })
    .await?;
    let k_admin_s = ids
        .add_api_key(P1, "Admin", vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let k_viewer_s = ids
        .add_api_key(P1, "Viewer", vec![UserPermission::allow("Viewer")])
        .await?;

    let app = BaseApiRouter::build(BaseApiConfig {
        executor: executor.clone(),
        auth_resolver: ids.resolver(true),
        service_config: PgServiceConfig {
            encryption_secret: "router-edge-secret-32-bytes-long!".to_string(),
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: Some(Arc::new(FailingMarkdownResolver)),
        mount_prefix: "/api".to_string(),
    });

    // An incident that shows the same picture twice.
    let (st, created) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &k_admin_s)],
        Some(json!({
            "data": {
                "title": "Comma, \"Quoted\"\nIncident",
                "description": "See ![a](/file/image/access-token/ab12) and again ![b](/file/image/access-token/ab12)"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let inc_id = created["_id"].as_str().ok_or("id")?.to_string();

    // 1. FailingMarkdownResolver returning TooManyRequests -> 429!
    let (st, _hdrs, _) = req_raw(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &[("apikey", &k_admin_s)],
        b"",
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    // 2. Stringified pagination params in JSON body (`skip: "0"`, `limit: "5"`) + CSV escaping
    let (st, _, csv) = req_raw(
        &app,
        Method::POST,
        "/api/incident/get-list?output-type=csv",
        &[("apikey", &k_admin_s)],
        br#"{"skip":"0","limit":"5","select":{"title":true}}"#,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(csv.contains("\"Comma, \"\"Quoted\"\"\nIncident\""));
    assert_eq!(ou_base_api::render_rows_as_csv(&[]), "");

    // 3. get-item with readableColumnsOnly=true
    let (st, item) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{inc_id}/get-item?readableColumnsOnly=true"),
        &[("apikey", &k_viewer_s)],
        Some(json!({"select": {"title": true, "deletedByUserId": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(item.get("title").is_some());

    // 4. Malformed JSON across all endpoints -> 400 BadData
    let bad_json = b"{not-valid-json";
    for (method, uri) in [
        (Method::POST, "/api/incident/get-list".to_string()),
        (Method::POST, "/api/incident/count".to_string()),
        (Method::POST, "/api/incident/count-by-group".to_string()),
        (Method::POST, format!("/api/incident/{inc_id}/get-item")),
        (Method::PUT, format!("/api/incident/{inc_id}")),
        (Method::DELETE, format!("/api/incident/{inc_id}")),
        (Method::POST, "/api/incident/record-ownership".to_string()),
        (
            Method::POST,
            format!("/api/status-page-group/{inc_id}/move"),
        ),
    ] {
        let (s, _, _) = req_raw(&app, method, &uri, &[("apikey", &k_admin_s)], bad_json).await?;
        assert_eq!(s, StatusCode::BAD_REQUEST, "expected 400 on {uri}");
    }

    // 5. Service errors across count-by-group, update (list conflict), delete (viewer 422), record-ownership (anon 401), move (404)
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count-by-group",
        &[("apikey", &k_admin_s)],
        Some(json!({"groupBy": ["_id"]})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{inc_id}"),
        &[("apikey", &k_admin_s)],
        Some(json!({"data": {"labels": [L1]}, "addToList": {"labels": [L2]}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{inc_id}"),
        &[("apikey", &k_viewer_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/record-ownership",
        &[],
        Some(json!({"ids": [inc_id]})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/status-page-group/{}/move", Uuid::new_v4()),
        &[("apikey", &k_admin_s)],
        Some(json!({"placeOfId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 6. get-list count error propagation via injected DB error
    executor.inject_next_driver_error(ou_db_pg::PgDriverErrorInfo {
        code: Some("57014".to_string()),
        message: "statement timeout".to_string(),
        detail: None,
        table: None,
        constraint: None,
    });
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &k_admin_s)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);

    // 7. markdown-files error propagation on viewer
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &[("apikey", &k_viewer_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    Ok(())
}

// ============================================================================
// Granular Named BaseAPI HTTP & Auth Security Matrix (35+ discrete test cases)
// ============================================================================

struct MinimalDefaultEnterpriseResolver;

#[async_trait::async_trait]
impl ou_base_api::AuthResolver for MinimalDefaultEnterpriseResolver {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        false
    }
    async fn verify_mcp_delegation(
        &self,
        _: &str,
    ) -> Result<ou_base_api::McpDelegationClaims, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::NotAuthenticated("nope".into()))
    }
    async fn resolve_api_key(
        &self,
        _: Uuid,
    ) -> Result<Option<ou_base_api::ResolvedApiKey>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn resolve_user_session(&self, _: &str) -> Result<UserSessionClaims, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::NotAuthenticated("nope".into()))
    }
    async fn is_user_blocked(&self, _: &str) -> Result<bool, ou_db_pg::DbError> {
        Ok(false)
    }
    async fn get_project(&self, _: &str) -> Result<Option<ProjectAuthState>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn check_project_sso(
        &self,
        _: &str,
        _: &str,
        _: &http::HeaderMap,
    ) -> Result<ou_base_api::SsoCheckStatus, ou_db_pg::DbError> {
        Ok(ou_base_api::SsoCheckStatus::Satisfied)
    }
    async fn get_user_global_permissions(
        &self,
        _: &str,
    ) -> Result<UserGlobalAccessPermission, ou_db_pg::DbError> {
        Ok(UserGlobalAccessPermission::default())
    }
    async fn get_user_tenant_permissions(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<UserTenantAccessPermission>, ou_db_pg::DbError> {
        Ok(None)
    }
    async fn get_user_team_ids(&self, _: &str, _: &str) -> Result<Vec<String>, ou_db_pg::DbError> {
        Ok(vec![])
    }
}

/// A router over a fresh store, whose project P1 has an owner's API key.
struct Harness {
    app: Router,
    exec: Arc<InMemoryPgExecutor>,
    key: String,
}

async fn harness(ids: &dyn Identities) -> Result<Harness, Box<dyn std::error::Error>> {
    ids.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    })
    .await?;
    let key = ids
        .add_api_key(P1, "OwnerKey", vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let app = router_over(&exec, ids.resolver(true));
    Ok(Harness { app, exec, key })
}

#[tokio::test]
async fn auth_resolver_default_enterprise_edition_returns_true() {
    use ou_base_api::AuthResolver as _;
    assert!(
        MinimalDefaultEnterpriseResolver
            .is_enterprise_edition()
            .await
    );
}

#[tokio::test]
async fn base_api_mounts_all_654_crud_models_and_conditional_routes(
) -> Result<(), Box<dyn std::error::Error>> {
    let (app, summary) = BaseApiRouter::build_with_summary(BaseApiConfig {
        executor: Arc::new(InMemoryPgExecutor::new()),
        auth_resolver: Arc::new(InMemoryAuthResolver::new("s")),
        service_config: PgServiceConfig::default(),
        markdown_files_resolver: Some(Arc::new(FailingMarkdownResolver)),
        mount_prefix: "/api".into(),
    });
    assert_eq!(summary.total_pg_models, 707);
    assert_eq!(summary.mounted_crud_models, 651);
    assert_eq!(summary.markdown_files_models, 80);
    assert_eq!(summary.record_ownership_models, 44);
    assert_eq!(summary.move_in_list_models, 45);

    // The sessions people sign in with, one-time verification/2FA backup tokens, and license links
    // have no BaseAPI CRUD routes of their own.
    for path in [
        "dashboard-private-user-session",
        "email-verification-token",
        "enterprise-license-access-link",
        "form-private-user-session",
        "status-page-private-user-session",
        "user-session",
        "user-two-factor-backup-code",
    ] {
        for (method, uri) in [
            (Method::POST, format!("/api/{path}")),
            (Method::POST, format!("/api/{path}/get-list")),
            (
                Method::DELETE,
                format!("/api/{path}/00000000-0000-4000-8000-000000000001"),
            ),
        ] {
            let request = Request::builder()
                .method(method.clone())
                .uri(&uri)
                .body(Body::from("{}"))?;
            let answer = app.clone().oneshot(request).await?;
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn base_api_create_and_fields_left_out_header() -> Result<(), Box<dyn std::error::Error>> {
    create_and_fields_left_out_header(&InMemory::new("harness-jwt-secret")).await
}

async fn create_and_fields_left_out_header(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/incident")
        .header("apikey", &key_s)
        .body(Body::from(serde_json::to_vec(&json!({
            "data": { "title": "LeftOut", "incidentNumber": 55, "deletedByUserId": U1 }
        }))?))?;
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let left_out = resp
        .headers()
        .get("x-oneuptime-fields-left-out")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(left_out.contains("incidentNumber"));
    assert!(left_out.contains("deletedByUserId"));
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_supports_post_and_get_with_pagination(
) -> Result<(), Box<dyn std::error::Error>> {
    get_list_supports_post_and_get_with_pagination(&InMemory::new("harness-jwt-secret")).await
}

async fn get_list_supports_post_and_get_with_pagination(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    for i in 0..3 {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": format!("Inc-{i}")}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    let (st_get, list_get) = req_json(
        &app,
        Method::GET,
        "/api/incident/get-list?skip=1&limit=1",
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(list_get["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_get["count"], 3);

    let (st_skip, list_skip) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"skipCount": true, "limit": 2})),
    )
    .await?;
    assert_eq!(st_skip, StatusCode::OK);
    assert_eq!(list_skip["count"], 0);
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_reads_the_sorts_list_widgets_send(
) -> Result<(), Box<dyn std::error::Error>> {
    get_list_reads_the_sorts_list_widgets_send(&InMemory::new("harness-jwt-secret")).await
}

/// The orders the Dashboard's list widgets send when a viewer sorts a column (#15417,
/// `DashboardWidgetSorts`): through a relation of one record by its own field, and
/// `{ direction, nulls }`, read; a relation of many records refused, saying what to send.
async fn get_list_reads_the_sorts_list_widgets_send(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    for title in ["b", "c", "a"] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": title}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    for (path, sort) in [
        // Any text column Z to A, the records that hold none last.
        (
            "/api/incident/get-list",
            json!({"title": {"direction": "DESC", "nulls": "LAST"}}),
        ),
        // An incident list by state and by severity: their places in the project's lists.
        (
            "/api/incident/get-list",
            json!({"currentIncidentState": {"order": "ASC"}, "title": "ASC"}),
        ),
        (
            "/api/incident/get-list",
            json!({"incidentSeverity": {"order": {"direction": "DESC", "nulls": "LAST"}}}),
        ),
        // A monitor list by status, worst first.
        (
            "/api/monitor/get-list",
            json!({"currentMonitorStatus": {"priority": {"direction": "DESC", "nulls": "LAST"}}}),
        ),
        // A Kubernetes list by cluster.
        (
            "/api/kubernetes-resource/get-list",
            json!({"kubernetesCluster": {"name": "ASC"}}),
        ),
    ] {
        let (st, body) = req_json(
            &app,
            Method::POST,
            path,
            &[("apikey", &key_s)],
            Some(json!({"sort": sort})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{path} {sort}: {body}");
    }
    let (_, titles) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"select": {"title": true}, "sort": {"title": {"direction": "DESC", "nulls": "LAST"}}})),
    )
    .await?;
    let titles: Vec<&str> = titles["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["title"].as_str())
        .collect();
    assert_eq!(titles, ["c", "b", "a"]);
    let (st, refused) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"sort": {"labels": {"name": "ASC"}}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["error"],
        "Incidents cannot be sorted by \"labels\": it holds a list of Labels for each Incident, and a list of records cannot order a list, as it has no one value to sort by. Sort by a field that holds one value, as in { \"createdAt\": \"DESC\" }."
    );
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_rejects_limit_over_10000_and_negative_skip(
) -> Result<(), Box<dyn std::error::Error>> {
    get_list_rejects_limit_over_10000_and_negative_skip(&InMemory::new("harness-jwt-secret")).await
}

async fn get_list_rejects_limit_over_10000_and_negative_skip(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let (s1, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"limit": 10001})),
    )
    .await?;
    assert_eq!(s1, StatusCode::BAD_REQUEST);

    let (s2, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"skip": -1})),
    )
    .await?;
    assert_eq!(s2, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn base_api_get_list_capped_count_up_to() -> Result<(), Box<dyn std::error::Error>> {
    get_list_capped_count_up_to(&InMemory::new("harness-jwt-secret")).await
}

async fn get_list_capped_count_up_to(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    for i in 0..4 {
        let _ = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": format!("Cap-{i}")}})),
        )
        .await?;
    }
    let (st, res) = req_json(
        &app,
        Method::POST,
        "/api/incident/get-list",
        &[("apikey", &key_s)],
        Some(json!({"limit": 1, "countUpTo": 2})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["count"], 2);
    assert_eq!(res["isCountCapped"], true);
    Ok(())
}

#[tokio::test]
async fn base_api_count_and_count_by_group_routes() -> Result<(), Box<dyn std::error::Error>> {
    count_and_count_by_group_routes(&InMemory::new("harness-jwt-secret")).await
}

async fn count_and_count_by_group_routes(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    for vis in [true, true, false] {
        let _ = req_json(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", &key_s)],
            Some(json!({"data": {"title": "G", "isVisibleOnStatusPage": vis}})),
        )
        .await?;
    }
    let (st_c, c) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("apikey", &key_s)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_c, StatusCode::OK);
    assert_eq!(c["count"], 3);

    let (st_g, g) = req_json(
        &app,
        Method::POST,
        "/api/incident/count-by-group",
        &[("apikey", &key_s)],
        Some(json!({"groupBy": ["isVisibleOnStatusPage"]})),
    )
    .await?;
    assert_eq!(st_g, StatusCode::OK);
    assert_eq!(g["hasMore"], false);
    assert_eq!(g["groups"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test]
async fn base_api_get_item_returns_404_when_missing() -> Result<(), Box<dyn std::error::Error>> {
    get_item_returns_404_when_missing(&InMemory::new("harness-jwt-secret")).await
}

async fn get_item_returns_404_when_missing(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/incident/{}/get-item", Uuid::new_v4()),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn base_api_put_and_post_update_item_aliases() -> Result<(), Box<dyn std::error::Error>> {
    put_and_post_update_item_aliases(&InMemory::new("harness-jwt-secret")).await
}

async fn put_and_post_update_item_aliases(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let (_, created) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Original"}})),
    )
    .await?;
    let id = created["_id"].as_str().ok_or("id")?;

    let (st1, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{id}"),
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "ViaPUT"}})),
    )
    .await?;
    assert_eq!(st1, StatusCode::OK);

    let (st2, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{id}/update-item"),
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "ViaPOST"}})),
    )
    .await?;
    assert_eq!(st2, StatusCode::OK);

    let (st3, item) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{id}/get-item"),
        &[("apikey", &key_s)],
        Some(json!({"select": {"title": true}})),
    )
    .await?;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(item["title"], "ViaPOST");
    Ok(())
}

/// Regression test for #14402: a non-master-admin Project Owner (and Project Member)
/// submitting the exact Dashboard `ModelForm` payload (`_id`, `createdAt`, `updatedAt`
/// alongside edited fields) to `PUT /api/monitor/{id}` and `POST /api/monitor/{id}/update-item`
/// succeeds with 200 instead of 400 "Cannot modify primary key '_id' on update.".
#[tokio::test]
async fn base_api_non_master_admin_model_form_put_monitor_succeeds(
) -> Result<(), Box<dyn std::error::Error>> {
    non_master_admin_model_form_put_monitor_succeeds(&InMemory::new("harness-jwt-secret")).await
}

async fn non_master_admin_model_form_put_monitor_succeeds(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness { app, .. } = harness(ids).await?;
    let owner_id = Uuid::new_v4().to_string();
    let member_id = Uuid::new_v4().to_string();
    ids.add_member(
        &owner_id,
        P1,
        &[],
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    ids.add_member(
        &member_id,
        P1,
        &[],
        vec![UserPermission::allow("ProjectMember")],
    )
    .await?;

    let owner_bearer = format!("Bearer {}", ids.session_token(&owner_id, false).await?);
    let member_bearer = format!("Bearer {}", ids.session_token(&member_id, false).await?);

    // 0. Create a MonitorStatus in project P1 so the Monitor references a valid tenant record.
    let (ms_status, ms_created) = req_json(
        &app,
        Method::POST,
        "/api/monitor-status",
        &[("authorization", &owner_bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "name": "Operational",
                "color": "#22c55e",
                "isOperationalState": true,
                "priority": 1,
            }
        })),
    )
    .await?;
    assert_eq!(ms_status, StatusCode::OK, "monitor-status={ms_created}");
    let monitor_status_id = ms_created["_id"].as_str().ok_or("monitor status _id")?;

    // 1. Non-master-admin Project Owner creates a Monitor.
    let (create_status, created) = req_json(
        &app,
        Method::POST,
        "/api/monitor",
        &[("authorization", &owner_bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "name": "Original Monitor",
                "monitorType": "Manual",
                "currentMonitorStatusId": monitor_status_id,
            }
        })),
    )
    .await?;
    assert_eq!(create_status, StatusCode::OK, "created={created}");
    let id = created["_id"].as_str().ok_or("monitor _id")?;

    // 2. Non-master-admin Project Owner submits exact `ModelForm` payload via `PUT /api/monitor/{id}`.
    let (put_status, put_body) = req_json(
        &app,
        Method::PUT,
        &format!("/api/monitor/{id}"),
        &[("authorization", &owner_bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "_id": id,
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-01T00:00:00.000Z",
                "name": "Updated",
            },
            "miscDataProps": {},
        })),
    )
    .await?;
    assert_eq!(put_status, StatusCode::OK, "body={put_body}");

    let (get_status, fetched) = req_json(
        &app,
        Method::POST,
        &format!("/api/monitor/{id}/get-item"),
        &[("authorization", &owner_bearer), ("tenantid", P1)],
        Some(json!({ "select": { "_id": true, "name": true } })),
    )
    .await?;
    assert_eq!(get_status, StatusCode::OK);
    assert_eq!(fetched["name"], json!("Updated"));

    // 3. Non-master-admin Project Member submits `ModelForm` payload via `PUT` and `POST .../update-item`.
    let (member_put_status, member_put_body) = req_json(
        &app,
        Method::PUT,
        &format!("/api/monitor/{id}"),
        &[("authorization", &member_bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "_id": id,
                "id": id,
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-02T00:00:00.000Z",
                "name": "UpdatedByMember",
            },
            "miscDataProps": {},
        })),
    )
    .await?;
    assert_eq!(member_put_status, StatusCode::OK, "body={member_put_body}");

    let (post_update_status, post_update_body) = req_json(
        &app,
        Method::POST,
        &format!("/api/monitor/{id}/update-item"),
        &[("authorization", &member_bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "_id": id,
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-03T00:00:00.000Z",
                "name": "UpdatedViaPost",
            },
            "miscDataProps": {},
        })),
    )
    .await?;
    assert_eq!(
        post_update_status,
        StatusCode::OK,
        "body={post_update_body}"
    );

    let (get_status2, fetched2) = req_json(
        &app,
        Method::POST,
        &format!("/api/monitor/{id}/get-item"),
        &[("authorization", &member_bearer), ("tenantid", P1)],
        Some(json!({ "select": { "_id": true, "name": true } })),
    )
    .await?;
    assert_eq!(get_status2, StatusCode::OK);
    assert_eq!(fetched2["name"], json!("UpdatedViaPost"));
    Ok(())
}

/// Regression test for #14412: `BaseApiRouter` does not clamp `POST /api/file` or large
/// status-page/dashboard writes to 1 MiB (or Axum's 2 MiB default).
#[tokio::test]
async fn base_api_file_and_large_model_writes_accept_bodies_over_two_mib(
) -> Result<(), Box<dyn std::error::Error>> {
    let ids = InMemory::new("harness-jwt-secret");
    let Harness { app, .. } = harness(&ids).await?;
    let user_id = Uuid::new_v4().to_string();
    ids.add_member(
        &user_id,
        P1,
        &[],
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    let bearer = format!("Bearer {}", ids.session_token(&user_id, false).await?);

    // 700 KB uploaded as a Dashboard `Buffer` JSON byte array (~2.1 MiB JSON, above both
    // the 1 MiB ordinary limit and Axum's 2 MiB default).
    let file_bytes = vec![65u8; 700_000];
    let (file_status, file_body) = req_json(
        &app,
        Method::POST,
        "/api/file",
        &[("authorization", &bearer)],
        Some(json!({
            "data": {
                "name": "large-upload.zip",
                "fileType": "application/zip",
                "file": {
                    "_type": "Buffer",
                    "value": {
                        "type": "Buffer",
                        "data": file_bytes,
                    }
                }
            }
        })),
    )
    .await?;
    assert_eq!(file_status, StatusCode::OK, "file_body={file_body}");
    assert_eq!(file_body["file"]["value"]["data"], json!(file_bytes));

    // Large custom CSS (> 2 MiB) on `POST /api/status-page` and `PUT /api/status-page/{id}`.
    let big_css = "a".repeat(2_200_000);
    let (sp_status, sp_created) = req_json(
        &app,
        Method::POST,
        "/api/status-page",
        &[("authorization", &bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "name": "Large Status Page",
                "customCSS": big_css,
            }
        })),
    )
    .await?;
    assert_eq!(sp_status, StatusCode::OK, "sp_created={sp_created}");
    let sp_id = sp_created["_id"].as_str().ok_or("status page _id")?;

    let (sp_put_status, sp_put_body) = req_json(
        &app,
        Method::PUT,
        &format!("/api/status-page/{sp_id}"),
        &[("authorization", &bearer), ("tenantid", P1)],
        Some(json!({
            "data": {
                "_id": sp_id,
                "customCSS": "b".repeat(2_200_000),
            }
        })),
    )
    .await?;
    assert_eq!(sp_put_status, StatusCode::OK, "sp_put_body={sp_put_body}");
    Ok(())
}

#[tokio::test]
async fn base_api_delete_and_post_delete_item_aliases() -> Result<(), Box<dyn std::error::Error>> {
    delete_and_post_delete_item_aliases(&InMemory::new("harness-jwt-secret")).await
}

async fn delete_and_post_delete_item_aliases(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let (_, c1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "D1"}})),
    )
    .await?;
    let (_, c2) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "D2"}})),
    )
    .await?;
    let id1 = c1["_id"].as_str().ok_or("id1")?;
    let id2 = c2["_id"].as_str().ok_or("id2")?;

    let (s1, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{id1}"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s1, StatusCode::OK);

    let (s2, _) = req_json(
        &app,
        Method::POST,
        &format!("/api/incident/{id2}/delete-item"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s2, StatusCode::OK);

    // Deleting already soft-deleted item returns 404
    let (s3, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{id1}"),
        &[("apikey", &key_s)],
        None,
    )
    .await?;
    assert_eq!(s3, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn base_api_sanitizes_prototype_pollution_keys() -> Result<(), Box<dyn std::error::Error>> {
    sanitizes_prototype_pollution_keys(&InMemory::new("harness-jwt-secret")).await
}

async fn sanitizes_prototype_pollution_keys(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({
            "__proto__": { "isAdmin": true },
            "constructor": { "prototype": {} },
            "data": { "title": "Safe", "__proto__": { "evil": 1 } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["title"], "Safe");
    assert!(body.get("__proto__").is_none());
    Ok(())
}

#[tokio::test]
async fn base_api_auth_precedence_mcp_rejects_co_present_apikey(
) -> Result<(), Box<dyn std::error::Error>> {
    auth_precedence_mcp_rejects_co_present_apikey(&InMemory::new("harness-jwt-secret")).await
}

async fn auth_precedence_mcp_rejects_co_present_apikey(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app, key: key_s, ..
    } = harness(ids).await?;
    let mcp_token = ids.mcp_delegation_token(U1, P1).await?;
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[
            ("x-oneuptime-mcp-delegation", &mcp_token),
            ("apikey", &key_s),
        ],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn base_api_auth_rejects_invalid_apikey_without_falling_back_to_jwt(
) -> Result<(), Box<dyn std::error::Error>> {
    auth_rejects_invalid_apikey_without_falling_back_to_jwt(&InMemory::new("harness-jwt-secret"))
        .await
}

async fn auth_rejects_invalid_apikey_without_falling_back_to_jwt(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness { app, .. } = harness(ids).await?;
    let jwt = ids.session_token(U1, true).await?;
    let bearer = format!("Bearer {jwt}");
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("apikey", "not-even-a-uuid"), ("authorization", &bearer)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid API Key");
    Ok(())
}

#[tokio::test]
async fn base_api_auth_rejects_tenant_plus_multi_tenant_header(
) -> Result<(), Box<dyn std::error::Error>> {
    auth_rejects_tenant_plus_multi_tenant_header(&InMemory::new("harness-jwt-secret")).await
}

async fn auth_rejects_tenant_plus_multi_tenant_header(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness { app, key, .. } = harness(ids).await?;
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", P1), ("is-multi-tenant-query", "true")],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A project API key puts the request in its own project: with the header as well, CommonAPI
    // refuses it through next(err).
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("apikey", &key), ("is-multi-tenant-query", "true")],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.starts_with("A request is made in one project")),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn base_api_auth_returns_405_unknown_tenant_and_403_blocked_project(
) -> Result<(), Box<dyn std::error::Error>> {
    auth_returns_405_unknown_tenant_and_403_blocked_project(&InMemory::new("harness-jwt-secret"))
        .await
}

async fn auth_returns_405_unknown_tenant_and_403_blocked_project(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness { app, .. } = harness(ids).await?;
    let missing_id = Uuid::new_v4().to_string();
    let (s405, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", &missing_id)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s405, StatusCode::METHOD_NOT_ALLOWED);

    let blocked_id = Uuid::new_v4().to_string();
    ids.add_project(ProjectAuthState {
        project_id: blocked_id.clone(),
        is_blocked: true,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    })
    .await?;
    let (s403, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("tenantid", &blocked_id)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s403, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn base_api_auth_returns_406_when_sso_awaited_and_200_once_satisfied(
) -> Result<(), Box<dyn std::error::Error>> {
    auth_returns_406_when_sso_awaited_and_200_once_satisfied(&InMemory::new("harness-jwt-secret"))
        .await
}

async fn auth_returns_406_when_sso_awaited_and_200_once_satisfied(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness { app, .. } = harness(ids).await?;
    let sso_pid = Uuid::new_v4().to_string();
    ids.add_project(ProjectAuthState {
        project_id: sso_pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: true,
    })
    .await?;
    ids.add_member(
        U1,
        &sso_pid,
        &[],
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    let jwt = ids.session_token(U1, false).await?;
    let mut cookie = format!("user-token={jwt}");

    let (s406, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("cookie", &cookie), ("tenantid", &sso_pid)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s406, StatusCode::NOT_ACCEPTABLE);

    if let Some(sso_cookie) = ids.sign_in_with_sso(U1, &sso_pid).await? {
        cookie = format!("{cookie}; {sso_cookie}");
    }
    let (s200, _) = req_json(
        &app,
        Method::POST,
        "/api/incident/count",
        &[("cookie", &cookie), ("tenantid", &sso_pid)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(s200, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn base_api_tells_nobody_outside_a_project_what_it_pays(
) -> Result<(), Box<dyn std::error::Error>> {
    nobody_outside_a_project_is_told_what_it_pays(&InMemory::new("harness-jwt-secret")).await
}

/// A project's plan, and whether its subscription is paid, are columns only its people read:
/// whoever is outside it, signed in or not, gets one answer whatever the project pays. Its own
/// people are still held to its plan, and told so.
async fn nobody_outside_a_project_is_told_what_it_pays(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    // A server that bills its projects.
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(InMemoryPgExecutor::new()),
        auth_resolver: ids.resolver(true),
        service_config: PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(true),
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let paying = [
        (Some(PlanType::Enterprise), false),
        (Some(PlanType::Scale), false),
        (Some(PlanType::Growth), false),
        (Some(PlanType::Free), false),
        (Some(PlanType::Growth), true),
        // No plan chosen yet.
        (None, false),
    ];
    let mut projects = Vec::new();
    for (current_plan, is_subscription_unpaid) in paying {
        let project_id = Uuid::new_v4().to_string();
        ids.add_project(ProjectAuthState {
            project_id: project_id.clone(),
            is_blocked: false,
            current_plan,
            is_subscription_unpaid,
            requires_sso: false,
        })
        .await?;
        projects.push(project_id);
    }

    let outsider = format!("Bearer {}", ids.session_token(U2, false).await?);
    let (list, create) = (json!({}), json!({ "data": {} }));
    for (is_signed_in, path, body) in [
        // Tables a plan opens, one for each, and two that no plan does.
        (true, "/api/api-key", &create),
        (true, "/api/api-key/get-list", &list),
        (true, "/api/project-sso", &create),
        (true, "/api/project-sso/get-list", &list),
        (true, "/api/project-scim", &create),
        (true, "/api/project-scim/get-list", &list),
        (true, "/api/workflow/get-list", &list),
        (true, "/api/incident/get-list", &list),
        (true, "/api/incident", &create),
        // What is a person's own, and what is anybody's.
        (true, "/api/team-member/get-list", &list),
        (true, "/api/user-notification-log/get-list", &list),
        (true, "/api/project-user-profile", &create),
        (true, "/api/reseller/get-list", &list),
        (false, "/api/reseller/get-list", &list),
        (false, "/api/api-key/get-list", &list),
        (false, "/api/incident", &create),
    ] {
        let mut answers = Vec::new();
        for project in &projects {
            let mut headers = vec![("tenantid", project.as_str())];
            if is_signed_in {
                headers.push(("authorization", outsider.as_str()));
            }
            let body = Some(body.clone());
            answers.push(req_json(&app, Method::POST, path, &headers, body).await?);
        }
        for (answer, pays) in answers.iter().zip(paying) {
            assert_eq!(answer, &answers[0], "{path} {is_signed_in} {pays:?}");
        }
        let words = answers[0].1.to_string().to_lowercase();
        for told in ["unpaid", "upgrade", "growth", "scale", "enterprise"] {
            assert!(!words.contains(told), "{path} {is_signed_in}: {words}");
        }
    }

    // Its own people are held to what it pays, and told.
    let member = format!("Bearer {}", ids.session_token(U1, false).await?);
    for (project, pays) in projects.iter().zip(paying) {
        let owner = vec![UserPermission::allow("ProjectOwner")];
        ids.add_member(U1, project, &[], owner).await?;
        let headers = [
            ("tenantid", project.as_str()),
            ("authorization", member.as_str()),
        ];
        let (status, told) = req_json(
            &app,
            Method::POST,
            "/api/project-sso",
            &headers,
            Some(create.clone()),
        )
        .await?;
        let words = told.to_string();
        let is_told = match pays {
            (Some(_), true) => words.contains("unpaid"),
            (Some(PlanType::Free | PlanType::Growth), _) => words.contains("Scale plan"),
            (Some(_), _) => !words.contains(" plan"),
            (None, _) => words.contains(" plan"),
        };
        assert!(is_told, "{pays:?} {status} {words}");
    }
    Ok(())
}

#[tokio::test]
async fn base_api_move_in_list_endpoint_renumbers_siblings(
) -> Result<(), Box<dyn std::error::Error>> {
    move_in_list_endpoint_renumbers_siblings(&InMemory::new("harness-jwt-secret")).await
}

async fn move_in_list_endpoint_renumbers_siblings(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app,
        exec,
        key: key_s,
    } = harness(ids).await?;
    let sp_id = Uuid::new_v4().to_string();
    // The status page the groups are of, the project's own.
    let page = json!({"_id": sp_id, "projectId": P1, "name": "Status", "slug": "status"});
    exec.seed_row("StatusPage", page.as_object().cloned().ok_or("obj")?);
    let (_, g1) = req_json(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", &key_s)],
        Some(json!({"data": {"name": "First", "statusPageId": sp_id, "order": 1}})),
    )
    .await?;
    let (_, g2) = req_json(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", &key_s)],
        Some(json!({"data": {"name": "Second", "statusPageId": sp_id, "order": 2}})),
    )
    .await?;
    let id1 = g1["_id"].as_str().ok_or("id1")?;
    let id2 = g2["_id"].as_str().ok_or("id2")?;

    let (st, moved) = req_json(
        &app,
        Method::POST,
        &format!("/api/status-page-group/{id2}/move"),
        &[("apikey", &key_s)],
        Some(json!({"placeOfId": id1})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(moved["changedRows"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test]
async fn base_api_record_ownership_endpoint_masks_unreadable_records(
) -> Result<(), Box<dyn std::error::Error>> {
    record_ownership_endpoint_masks_unreadable_records(&InMemory::new("harness-jwt-secret")).await
}

async fn record_ownership_endpoint_masks_unreadable_records(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app,
        exec,
        key: key_s,
    } = harness(ids).await?;
    seed_labels(&exec, P1, &[L1, L2])?;
    let (_, c1) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Visible", "labels": [L1]}})),
    )
    .await?;
    let (_, c2) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "Hidden", "labels": [L2]}})),
    )
    .await?;
    let id1 = c1["_id"].as_str().ok_or("id1")?;
    let id2 = c2["_id"].as_str().ok_or("id2")?;

    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id1, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );
    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id2, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );

    let l1_key_s = ids
        .add_api_key(
            P1,
            "L1Reader",
            vec![UserPermission::allow("ReadProjectIncident").with_labels([L1])],
        )
        .await?;

    let (st, resp) = req_json(
        &app,
        Method::POST,
        "/api/incident/record-ownership",
        &[("apikey", &l1_key_s)],
        Some(json!({"ids": [id1, id2]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Only the record the key may read is answered; a key owns nothing itself, and its grant is
    // given on no team, so no owner of it is named.
    let records = resp["records"].as_object().ok_or("records")?;
    assert_eq!(
        records.get(id1),
        Some(&json!({ "isOwnedByCaller": false, "teamIds": [] }))
    );
    assert!(!records.contains_key(id2));
    assert!(!resp.to_string().contains(U1));
    Ok(())
}

#[tokio::test]
async fn base_api_unwritten_by_id_distinguishes_404_from_422(
) -> Result<(), Box<dyn std::error::Error>> {
    unwritten_by_id_distinguishes_404_from_422(&InMemory::new("harness-jwt-secret")).await
}

async fn unwritten_by_id_distinguishes_404_from_422(
    ids: &dyn Identities,
) -> Result<(), Box<dyn std::error::Error>> {
    let Harness {
        app,
        exec,
        key: key_s,
    } = harness(ids).await?;
    seed_labels(&exec, P1, &[L1, L2])?;
    let (_, c) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key_s)],
        Some(json!({"data": {"title": "BlockedEdit", "labels": [L2]}})),
    )
    .await?;
    let id = c["_id"].as_str().ok_or("id")?;

    // Caller can READ project-wide, but EDIT is restricted to L1 -> update returns 422 (NOT 404)!
    let narrow_s = ids
        .add_api_key(
            P1,
            "NarrowEdit",
            vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("EditProjectIncident").with_labels([L1]),
            ],
        )
        .await?;

    let (s422, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{id}"),
        &[("apikey", &narrow_s)],
        Some(json!({"data": {"title": "Nope"}})),
    )
    .await?;
    assert_eq!(s422, StatusCode::UNPROCESSABLE_ENTITY);

    // Updating non-existent ID returns 404!
    let (s404, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{}", Uuid::new_v4()),
        &[("apikey", &narrow_s)],
        Some(json!({"data": {"title": "Missing"}})),
    )
    .await?;
    assert_eq!(s404, StatusCode::NOT_FOUND);
    Ok(())
}

// ============================================================================
// The same scenarios, with PgAuthResolver reading who is who from PostgreSQL
// ============================================================================

/// Runs each scenario with a resolver of its own over `pool`.
macro_rules! over_pg {
    ($pool:expr, $($scenario:ident),+ $(,)?) => {
        $(
            $scenario(&OverPg::new($pool))
                .await
                .map_err(|error| format!("{}: {error}", stringify!($scenario)))?;
        )+
    };
}

#[tokio::test]
async fn the_security_matrix_holds_over_pg_auth_resolver() -> Result<(), Box<dyn std::error::Error>>
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    over_pg!(&pool, security_matrix, router_edges);
    Ok(())
}

#[tokio::test]
async fn the_router_scenarios_hold_over_pg_auth_resolver() -> Result<(), Box<dyn std::error::Error>>
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    over_pg!(
        &pool,
        create_and_fields_left_out_header,
        get_list_supports_post_and_get_with_pagination,
        get_list_reads_the_sorts_list_widgets_send,
        get_list_rejects_limit_over_10000_and_negative_skip,
        get_list_capped_count_up_to,
        count_and_count_by_group_routes,
        get_item_returns_404_when_missing,
        put_and_post_update_item_aliases,
        non_master_admin_model_form_put_monitor_succeeds,
        delete_and_post_delete_item_aliases,
        sanitizes_prototype_pollution_keys,
        auth_precedence_mcp_rejects_co_present_apikey,
        auth_rejects_invalid_apikey_without_falling_back_to_jwt,
        auth_rejects_tenant_plus_multi_tenant_header,
        auth_returns_405_unknown_tenant_and_403_blocked_project,
        auth_returns_406_when_sso_awaited_and_200_once_satisfied,
        nobody_outside_a_project_is_told_what_it_pays,
        move_in_list_endpoint_renumbers_siblings,
        record_ownership_endpoint_masks_unreadable_records,
        unwritten_by_id_distinguishes_404_from_422,
    );
    Ok(())
}

/// A clock the test moves.
struct MovedClock(AtomicI64);

impl AuthClock for MovedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A member whose memberships of a project end is refused from their next request there, on
/// the server that ended them and on every other one, once that server refreshes their
/// permissions as `TeamMemberService.refreshTokens` does. Until it does, the permissions
/// Valkey keeps (shared with Node's servers) would serve them for up to a day.
#[tokio::test]
async fn a_member_removed_is_refused_from_their_next_request_on_every_server(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ids = OverPg::new(&pool);
    ids.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    })
    .await?;
    ids.add_member(
        U1,
        P1,
        &[T1, T2],
        vec![UserPermission::allow("ReadProjectIncident").with_team(T1, Some("TeamOne"))],
    )
    .await?;
    let member = format!("Bearer {}", ids.session_token(U1, false).await?);
    let never_a_member = format!("Bearer {}", ids.session_token(U2, false).await?);

    // Two servers sharing a Valkey, each hearing the access changes announced on it.
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let clock = Arc::new(MovedClock(AtomicI64::new(Utc::now().timestamp_millis())));
    let server = || {
        Arc::new(
            pg_resolver(&pool, true)
                .with_shared_cache(valkey.clone())
                .with_announcements(valkey.clone())
                .with_clock(clock.clone()),
        )
    };
    let (here, there) = (server(), server());
    let _hears_here = here.listen_for_access_changes(valkey.as_ref()).await?;
    let _hears_there = there.listen_for_access_changes(valkey.as_ref()).await?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let (app_here, app_there) = (
        router_over(&exec, here.clone()),
        router_over(&exec, there.clone()),
    );
    let list = |app: Router, bearer: String| async move {
        req_json(
            &app,
            Method::POST,
            "/api/incident/get-list",
            &[("authorization", &bearer), ("tenantid", P1)],
            Some(json!({ "skipCount": true })),
        )
        .await
    };
    let refused = list(app_here.clone(), never_a_member.clone()).await?;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.1,
        json!({
            "error": "You do not have permission to read incidents. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident."
        })
    );
    for app in [&app_here, &app_there] {
        assert_eq!(list(app.clone(), member.clone()).await?.0, StatusCode::OK);
    }

    // Their memberships end. What each server keeps still lets them in, and once that runs
    // out, so does what Valkey keeps.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#)
        .bind(U1)
        .bind(P1)
        .execute(&pool)
        .await?;
    clock.0.fetch_add(31_000, Ordering::SeqCst);
    for app in [&app_here, &app_there] {
        assert_eq!(list(app.clone(), member.clone()).await?.0, StatusCode::OK);
    }

    // The server that ended them refreshes their permissions: their next request is refused,
    // as someone's who never was a member is.
    here.refresh_permissions_in_project(U1, P1).await?;
    assert_eq!(list(app_here.clone(), member.clone()).await?, refused);
    // What Node's servers read: their set in the project is gone, and their projects leave it
    // out.
    assert_eq!(
        valkey
            .get(&format!("project-permissions-{U1}:{P1}"))
            .await?,
        None
    );
    let projects: Value = serde_json::from_str(
        &valkey
            .get(&format!("user-{U1}"))
            .await?
            .ok_or("no global set")?,
    )?;
    assert_eq!(projects["projectIds"], json!([]), "{projects}");

    // The other server still keeps their permissions for half a minute, but it heard: it
    // refuses them too, from the time it heard.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while list(app_there.clone(), member.clone()).await? != refused {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;
    Ok(())
}

/// What each write handed its table's hooks beside the record, by the kind of write.
#[derive(Debug, Default)]
struct MiscHanded(Mutex<Vec<(&'static str, Value)>>);

/// A table's hook that keeps what each write hands it beside the record.
struct MiscRecorder(Arc<MiscHanded>);

impl MiscRecorder {
    fn keep(&self, write: &'static str, misc: &Map<String, Value>) {
        if let Ok(mut handed) = self.0 .0.lock() {
            handed.push((write, Value::Object(misc.clone())));
        }
    }
}

#[async_trait::async_trait]
impl ModelHooks for MiscRecorder {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.keep("create", &create_by.misc_data_props);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.keep("update", &update_by.misc_data_props);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.keep("delete", &delete_by.misc_data_props);
        Ok(OnDelete::new(delete_by))
    }
}

/// A create, an update and a delete hand the table's hooks what the request sends beside the
/// record, and never the keys the hooks keep their own state under between their stages.
#[tokio::test]
async fn base_api_hands_hooks_a_request_s_misc_data_without_the_hooks_own_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    let ids = InMemory::new("harness-jwt-secret");
    ids.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    })
    .await?;
    let key = ids
        .add_api_key(P1, "OwnerKey", vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let handed = Arc::new(MiscHanded::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::new(MiscRecorder(Arc::clone(&handed))))?;
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(InMemoryPgExecutor::new()),
        auth_resolver: ids.resolver(true),
        service_config: PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let sent = json!({
        "ownerUsers": [{"_id": U1}],
        "__ou_incident_subscriber_notification_update": {"title": "Not sent by the hook"},
        "__incidentRoleChange": {"memberId": "not-the-hook-s"},
    });

    let (status, created) = req_json(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", &key)],
        Some(json!({"data": {"title": "Checkout down"}, "miscDataProps": sent})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let id = created["_id"].as_str().ok_or("no id")?.to_string();
    let (status, _) = req_json(
        &app,
        Method::PUT,
        &format!("/api/incident/{id}"),
        &[("apikey", &key)],
        Some(json!({"data": {"title": "Checkout slow"}, "miscDataProps": sent})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/incident/{id}"),
        &[("apikey", &key)],
        Some(json!({"miscDataProps": sent})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let own = json!({"ownerUsers": [{"_id": U1}]});
    let handed = handed.0.lock().map_err(|_| "poisoned")?.clone();
    assert_eq!(
        handed,
        vec![
            ("create", own.clone()),
            ("update", own.clone()),
            ("delete", own)
        ]
    );
    Ok(())
}
