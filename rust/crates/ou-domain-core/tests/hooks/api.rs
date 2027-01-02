//! The generic CRUD API over a fresh database with Node's schema, as the server mounts it, with
//! the model hooks a test registers: one project, its owner, and requests in the owner's
//! session as the Dashboard sends them, in a master admin's, or with an API key of the
//! project's.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
    HEADER_PROJECT_ID,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, HookRegistryError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::infra_hooks::register_infra_hooks;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::TestPgDatabase;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The API, its database and who asks.
pub struct Api {
    pub app: Router,
    pub pool: PgPool,
    pub project: Uuid,
    /// The audit log of what this crate's own routes change ([`Self::with_domain_routes`]).
    pub audit: Arc<RecordingAuditEmitter>,
    owner_jwt: String,
    master_admin_jwt: String,
    resolver: Arc<InMemoryAuthResolver>,
    _db: TestPgDatabase,
}

/// Who makes a request: someone signed in, or an API key.
enum Caller<'a> {
    Session(&'a str),
    ApiKey(Uuid),
}

/// What the server tells probes of the work waiting for them, in a cache of the test's own.
pub struct ProbeHints(Arc<LocalCacheBackend>);

impl ProbeHints {
    /// Whether `probe` was told that `feature` has work for it since it was last asked; asking
    /// forgets what it was told.
    pub async fn told(&self, probe: Uuid, feature: &str) -> Res<bool> {
        let key = format!("probe-pending-work:{probe}");
        let raw = self.0.get(&key).await?.unwrap_or_default();
        self.0.delete(&key).await?;
        let hint: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        Ok(hint["flags"][feature] == Value::Bool(true))
    }
}

impl Api {
    /// The API with the infrastructure tables' hooks, and what they tell probes.
    pub async fn start_infra() -> Res<Option<(Self, ProbeHints)>> {
        let cache = Arc::new(LocalCacheBackend::new(64));
        let hooks_cache: Arc<dyn CacheBackend> = cache.clone();
        let api =
            Self::start(move |registry| register_infra_hooks(registry, Some(hooks_cache))).await?;
        Ok(api.map(|api| (api, ProbeHints(cache))))
    }

    /// Another project, which none of the callers is in.
    pub async fn other_project(&self) -> Res<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Other', $2, 1)"#)
            .bind(id)
            .bind(format!("other-{id}"))
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// A probe of the project's own.
    pub async fn own_probe(&self) -> Res<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId", "isGlobalProbe", "version")
               VALUES ($1, $2, 'Probe', $3, '1.0.0', $4, false, 1)"#,
        )
        .bind(id)
        .bind(format!("key-{id}"))
        .bind(format!("probe-{id}"))
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// What the server keeps of a record, read as OneUptime reads it: every column, its secrets
    /// decrypted.
    pub async fn saved(&self, table: &str, id: &str) -> Res<Value> {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let descriptor = find_table(table).ok_or("no such table")?;
        let row = service
            .find_one_by_id(
                descriptor,
                Uuid::parse_str(id)?,
                None,
                &InteractionProps::root(),
            )
            .await?
            .ok_or_else(|| format!("no {table} {id} is saved"))?;
        Ok(Value::Object(row))
    }

    /// Each create is refused, in these words.
    pub async fn refuses_creates(&self, path: &str, cases: &[(Value, &str)]) -> Res<()> {
        for (data, message) in cases {
            let (status, body) = self.create(path, data.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
            assert_eq!(message_of(&body), *message, "{data}");
        }
        Ok(())
    }

    /// Each update of the record is refused, in these words.
    pub async fn refuses_updates(&self, path: &str, id: &str, cases: &[(Value, &str)]) -> Res<()> {
        for (data, message) in cases {
            let (status, body) = self.update(path, id, data.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
            assert_eq!(message_of(&body), *message, "{data}");
        }
        Ok(())
    }

    /// The API with the hooks of every crate's base classes (`ou_model_hooks`) and `register`'s,
    /// or `None` when no PostgreSQL is configured for tests.
    pub async fn start(
        register: impl FnOnce(&mut PgHookRegistry) -> Result<(), HookRegistryError>,
    ) -> Res<Option<Self>> {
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
            auth_resolver: resolver.clone(),
            service_config: PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            app,
            pool,
            project,
            audit: Arc::default(),
            owner_jwt,
            master_admin_jwt,
            resolver,
            _db: db,
        }))
    }

    /// The same API with this crate's own routes before the CRUD ones, as the server has them.
    pub fn with_domain_routes(mut self) -> Self {
        let records = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                audit_emitter: Some(self.audit.clone()),
                ..PgServiceConfig::default()
            },
        );
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            self.resolver.clone(),
            Arc::new(PgCoreStore::new(self.pool.clone()).with_records(Arc::new(records))),
        );
        self.app = build_router(Arc::new(state)).fallback_service(self.app);
        self
    }

    /// A new API key of the project's, holding `permissions` in it, as the project's API keys
    /// page makes one.
    pub fn api_key(&self, permissions: &[&str]) -> Uuid {
        let key = Uuid::new_v4();
        self.resolver.add_project_api_key(
            key,
            self.project.to_string(),
            Uuid::new_v4().to_string(),
            "Deploy pipeline",
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission::allow(*permission))
                    .collect(),
            },
            false,
        );
        key
    }

    /// A new member of the project who holds `permissions` in it beside what every member holds,
    /// signed in: their session, for [`Self::ask_as`].
    pub async fn sign_in(&self, mut permissions: Vec<UserPermission>) -> Res<String> {
        let person = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Sam', $3, 1)"#)
            .bind(person)
            .bind(format!("sam-{person}@example.com"))
            .bind(format!("sam-{person}"))
            .execute(&self.pool)
            .await?;
        self.resolver.set_user_global_permissions(
            person.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![self.project.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        permissions.push(UserPermission::allow("ProjectUser"));
        self.resolver.set_user_tenant_permissions(
            person.to_string(),
            self.project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?)
    }

    /// A request in the session [`Self::sign_in`] gave, and the API's answer: its status and
    /// body.
    pub async fn ask_as(
        &self,
        session: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(Caller::Session(session), method, uri, body)
            .await
    }

    /// The project owner's request, and the API's answer: its status and body.
    pub async fn ask(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(Caller::Session(&self.owner_jwt), method, uri, body)
            .await
    }

    /// A request `caller` makes, and the API's answer: its status and body.
    async fn ask_in(
        &self,
        caller: Caller<'_>,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Res<(StatusCode, Value)> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(HEADER_PROJECT_ID, self.project.to_string());
        builder = match caller {
            Caller::Session(jwt) => builder.header("cookie", format!("user-token={jwt}")),
            Caller::ApiKey(key) => builder.header("apikey", key.to_string()),
        };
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
            Caller::Session(&self.master_admin_jwt),
            Method::PUT,
            &format!("/api/{path}/{id}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `POST /api/<path>` with `{ "data": data }`, made with the API key `key`.
    pub async fn create_with_api_key(
        &self,
        key: Uuid,
        path: &str,
        data: Value,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(
            Caller::ApiKey(key),
            Method::POST,
            &format!("/api/{path}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `PUT /api/<path>/<id>` with `{ "data": data }`, made with the API key `key`.
    pub async fn update_with_api_key(
        &self,
        key: Uuid,
        path: &str,
        id: &str,
        data: Value,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(
            Caller::ApiKey(key),
            Method::PUT,
            &format!("/api/{path}/{id}"),
            Some(serde_json::json!({ "data": data })),
        )
        .await
    }

    /// `POST <uri>` with `body`, made with the API key `key`.
    pub async fn post_with_api_key(
        &self,
        key: Uuid,
        uri: &str,
        body: Value,
    ) -> Res<(StatusCode, Value)> {
        self.ask_in(Caller::ApiKey(key), Method::POST, uri, Some(body))
            .await
    }

    /// `GET <uri>`, made with the API key `key`.
    pub async fn get_with_api_key(&self, key: Uuid, uri: &str) -> Res<(StatusCode, Value)> {
        self.ask_in(Caller::ApiKey(key), Method::GET, uri, None)
            .await
    }

    /// `DELETE /api/<path>/<id>`.
    pub async fn delete(&self, path: &str, id: &str) -> Res<(StatusCode, Value)> {
        self.ask(Method::DELETE, &format!("/api/{path}/{id}"), None)
            .await
    }
}

/// The answer of a write that succeeded.
pub fn ok((status, body): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::OK, "{body}");
    body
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
