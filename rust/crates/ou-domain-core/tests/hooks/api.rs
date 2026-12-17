//! The generic CRUD API over a fresh database with Node's schema, as the server mounts it, with
//! the model hooks a test registers: one project, its owner, and requests in the owner's
//! session as the Dashboard sends them, or in a master admin's.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
    HEADER_PROJECT_ID,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    HookRegistryError, PgHookRegistry, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The API, its database and who asks.
pub struct Api {
    pub app: Router,
    pub pool: PgPool,
    pub project: Uuid,
    owner_jwt: String,
    master_admin_jwt: String,
    _db: TestPgDatabase,
}

/// Registers what the hooks every table inherits, and the test's own, need.
pub type Register = fn(&mut PgHookRegistry) -> Result<(), HookRegistryError>;

impl Api {
    /// The API with the hooks of every crate's base classes (`ou_model_hooks`) and `register`'s,
    /// or `None` when no PostgreSQL is configured for tests.
    pub async fn start(register: Register) -> Res<Option<Self>> {
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        let owner = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#)
            .bind(project)
            .bind(format!("acme-{project}"))
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Owner', $3, 1)"#)
            .bind(owner)
            .bind(format!("owner-{owner}@example.com"))
            .bind(format!("owner-{owner}"))
            .execute(&pool)
            .await?;
        let resolver = Arc::new(InMemoryAuthResolver::new("hooks-api-secret"));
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
        let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: owner.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let master_admin = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isMasterAdmin", "version") VALUES ($1, $2, 'Admin', $3, TRUE, 1)"#)
            .bind(master_admin)
            .bind(format!("admin-{master_admin}@example.com"))
            .bind(format!("admin-{master_admin}"))
            .execute(&pool)
            .await?;
        let master_admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: master_admin.to_string(),
            is_master_admin: true,
            session_id: None,
            exp: None,
        })?;
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(&mut hooks, &ou_model_hooks::ModelHookDeps::new())?;
        register(&mut hooks)?;
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: resolver,
            service_config: PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            app,
            pool,
            project,
            owner_jwt,
            master_admin_jwt,
            _db: db,
        }))
    }

    /// The project owner's request, and the API's answer: its status and body.
    pub async fn ask(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(&self.owner_jwt, method, uri, body).await
    }

    /// A request in the session `jwt` signs, and the API's answer: its status and body.
    async fn ask_in(
        &self,
        jwt: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Res<(StatusCode, Value)> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", format!("user-token={jwt}"))
            .header(HEADER_PROJECT_ID, self.project.to_string());
        let body = match body {
            Some(body) => {
                builder = builder.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self.app.clone().oneshot(builder.body(body)?).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, body))
    }

    /// `POST /api/<path>` with `{ "data": data }`: a create.
    pub async fn create(&self, path: &str, data: Value) -> Res<(StatusCode, Value)> {
        self.ask(
            Method::POST,
            &format!("/api/{path}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `PUT /api/<path>/<id>` with `{ "data": data }`: an update.
    pub async fn update(&self, path: &str, id: &str, data: Value) -> Res<(StatusCode, Value)> {
        self.ask(
            Method::PUT,
            &format!("/api/{path}/{id}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `PUT /api/<path>/<id>` with `{ "data": data }` in a master admin's session.
    pub async fn update_as_master_admin(
        &self,
        path: &str,
        id: &str,
        data: Value,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(
            &self.master_admin_jwt,
            Method::PUT,
            &format!("/api/{path}/{id}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `DELETE /api/<path>/<id>`.
    pub async fn delete(&self, path: &str, id: &str) -> Res<(StatusCode, Value)> {
        self.ask(Method::DELETE, &format!("/api/{path}/{id}"), None)
            .await
    }
}

/// A created record's id, from the create's answer.
pub fn id_of(created: &Value) -> String {
    created["_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_default()
}

/// The words of a refusal, from its answer (`{"error": ...}`, as Node's error handler wrote it).
pub fn message_of(answer: &Value) -> String {
    answer["error"]
        .as_str()
        .or_else(|| answer["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| answer.to_string())
}
