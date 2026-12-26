//! The server the scenes ask: the CRUD routes over the hooks, and who is who read by
//! `PgAuthResolver` from rows written as Node writes them. The hooks and the resolver share one
//! cache, as every server shares Valkey, so what somebody may do is remembered between requests.

use crate::valkey::Valkey;
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::CacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const SECRET: &str = concat!("over-", "the-", "api-", "secret");

/// A project's server: the project, and the routes it is asked through.
pub struct Server {
    _db: TestPgDatabase,
    pub pool: PgPool,
    pub project: String,
    pub valkey: Arc<Valkey>,
    service_config: PgServiceConfig,
    app: Router,
}

/// Who asks: a person's session, or an API key.
pub struct Caller {
    /// The person's user id, or the key's.
    pub id: String,
    /// None for a key.
    session: String,
    credential: (&'static str, String),
}

impl Caller {
    /// A program that signs in with the API key `key`.
    pub fn with_key(id: &str, key: &str) -> Self {
        Self {
            id: id.to_string(),
            session: String::new(),
            credential: ("apikey", key.to_string()),
        }
    }
}

/// A permission row: the permission, block or allow, and what it is limited to: labels, or the
/// records its holder or the team owns.
pub struct Grant<'a> {
    pub permission: &'a str,
    pub is_block: bool,
    pub is_owned: bool,
    pub labels: &'a [&'a str],
}

pub fn allow<'a>(permission: &'a str, labels: &'a [&'a str]) -> Grant<'a> {
    Grant {
        permission,
        is_block: false,
        is_owned: false,
        labels,
    }
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

impl Server {
    /// A server with one project, or `None` where no PostgreSQL is set up for tests.
    pub async fn start() -> TestResult<Option<Self>> {
        Self::start_with(|deps| deps).await
    }

    /// The same, its hooks with what `add` gives them besides.
    pub async fn start_with(
        add: impl FnOnce(ModelHookDeps) -> ModelHookDeps,
    ) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let valkey = Arc::new(Valkey::new());
        let hook_cache: Arc<dyn HookCache> = valkey.clone();
        let auth_cache: Arc<dyn CacheBackend> = valkey.clone();
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache);
        register_model_hooks(&mut hooks, &add(deps))?;
        let service_config = PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        };
        let resolver = PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(SECRET.to_string()),
                previous_encryption_secret: None,
                billing_enabled: false,
                subscription_plans: Vec::new(),
                mcp_oauth_enabled: false,
                // Custom roles are the Enterprise Edition's.
                enterprise_edition: true,
            },
            SECRET.to_string(),
        )
        .with_shared_cache(auth_cache);
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::new(resolver),
            service_config: service_config.clone(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        let server = Self {
            _db: db,
            pool,
            project: new_id(),
            valkey,
            service_config,
            app,
        };
        server
            .run(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
                &[&server.project],
            )
            .await?;
        Ok(Some(server))
    }

    /// The service the routes write through, for an update that no route makes.
    pub fn service(&self) -> PgService {
        let executor = SqlxPgExecutor::new(self.pool.clone(), None);
        PgService::new(Arc::new(executor), self.service_config.clone())
    }

    /// Runs one statement with text values.
    pub async fn run(&self, sql: &'static str, values: &[&str]) -> TestResult {
        let mut query = sqlx::query(sql);
        for value in values {
            query = query.bind(*value);
        }
        query.execute(&self.pool).await?;
        Ok(())
    }

    /// A team that gives its members `grants`.
    pub async fn team(&self, grants: &[Grant<'_>]) -> TestResult<String> {
        let team = new_id();
        self.run(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
            &[&team, &self.project],
        )
        .await?;
        for grant in grants {
            let id = new_id();
            self.run(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5::boolean, $6)"#,
                &[&id, &self.project, &team, grant.permission, &grant.is_block.to_string(), scope_of(grant)],
            )
            .await?;
            for label in grant.labels {
                self.run(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
                    &[&id, label],
                )
                .await?;
            }
        }
        Ok(team)
    }

    /// Somebody signed in who is a member of `team`.
    pub async fn member_of(&self, team: &str) -> TestResult<Caller> {
        let caller = self.person(false).await?;
        self.run(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
            &[&new_id(), &self.project, team, &caller.id],
        )
        .await?;
        Ok(caller)
    }

    /// Somebody signed in, in no team.
    pub async fn person(&self, is_master_admin: bool) -> TestResult<Caller> {
        let user = new_id();
        self.run(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked") VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1, $2::boolean, false)"#,
            &[&user, &is_master_admin.to_string()],
        )
        .await?;
        let session = new_id();
        self.run(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked") VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
            &[&session, &user],
        )
        .await?;
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.clone(),
                email: format!("{user}@example.com"),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.clone(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            chrono::Utc::now().timestamp() - 1,
            900,
        );
        Ok(Caller {
            id: user,
            session,
            credential: ("authorization", format!("Bearer {token}")),
        })
    }

    /// `caller` confirms it's them in their session, as `POST /user/reauthentication` keeps it.
    pub async fn confirms(&self, caller: &Caller) -> TestResult {
        let kept = json!({
            "userId": caller.id, "confirmedAt": chrono::Utc::now().timestamp_millis(),
        });
        let key = format!("reauthentication:confirmed:{}", caller.session);
        let ten_minutes = Duration::from_secs(600);
        self.valkey.set(&key, kept.to_string(), ten_minutes).await?;
        Ok(())
    }

    /// Asks `path` under `/api` as `caller`, in the project: the status and the body.
    pub async fn ask(
        &self,
        caller: &Caller,
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str())
            .header(caller.credential.0, caller.credential.1.as_str())
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Creates a record as `caller`, who may: its id.
    pub async fn create(&self, caller: &Caller, path: &str, data: Value) -> TestResult<String> {
        let (status, answer) = self
            .ask(caller, Method::POST, path, json!({ "data": data }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
        Ok(answer["_id"].as_str().ok_or("no id")?.to_string())
    }

    /// The row `row` of `table` in the project: its ID.
    pub async fn row(&self, table: &str, mut row: Value) -> TestResult<String> {
        let id = new_id();
        row["_id"] = json!(id);
        row["version"] = json!(1);
        row["projectId"] = json!(self.project);
        let columns: Vec<String> = row
            .as_object()
            .into_iter()
            .flat_map(|row| row.keys().map(|column| format!("\"{column}\"")))
            .collect();
        let columns = columns.join(", ");
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(row)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Something of `table` with a name of its own.
    pub async fn named(&self, table: &str) -> TestResult<String> {
        let name = new_id();
        self.row(table, json!({ "name": name, "slug": name })).await
    }

    /// How many rows `sql` counts of the project.
    pub async fn count(&self, sql: &'static str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(sql)
            .bind(&self.project)
            .fetch_one(&self.pool)
            .await?)
    }
}

fn scope_of(grant: &Grant<'_>) -> &'static str {
    if grant.is_owned {
        "Owned"
    } else if grant.labels.is_empty() {
        "All"
    } else {
        "Labels"
    }
}
