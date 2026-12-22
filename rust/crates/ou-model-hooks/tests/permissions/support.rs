//! A project in a database of its own with the API over it, and the people who ask.

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{ModelHooks, PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("permissions-", "over-", "the-", "api");

/// How long an answer may take.
const ASK_BOUND: Duration = Duration::from_secs(60);

/// A project, its database, and the API over it.
pub struct World {
    _db: TestPgDatabase,
    pub pool: PgPool,
    pub project: Uuid,
    router: Router,
}

/// Somebody signed in, and the one team they are in.
pub struct Member {
    pub user: Uuid,
    pub team: Uuid,
    token: String,
}

/// What the API answered.
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub body: Value,
}

impl Answer {
    /// The refusal, as the CRUD routes answer it (`error`).
    pub fn message(&self) -> &str {
        self.body["error"]
            .as_str()
            .or_else(|| self.body["message"].as_str())
            .unwrap_or_default()
    }

    /// The id of the record the answer holds.
    pub fn id(&self) -> TestResult<Uuid> {
        let id = self.body["_id"]
            .as_str()
            .ok_or_else(|| format!("the answer holds no id: {}", self.body))?;
        Ok(id.parse()?)
    }
}

impl World {
    /// A project in a database of its own, or none where there is no test server.
    pub async fn new() -> TestResult<Option<Self>> {
        Self::with_hooks(&[]).await
    }

    /// The same, with `more` hooks beside this crate's: what a crate this one does not build on
    /// does to a table's writes, by table.
    pub async fn with_hooks(more: &[(&str, Arc<dyn ModelHooks>)]) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::new().with_postgres(pool.clone()),
        )?;
        for (table, table_hooks) in more {
            hooks.register(table, table_hooks.clone())?;
        }
        let resolver = PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(SECRET.to_string()),
                previous_encryption_secret: None,
                billing_enabled: false,
                subscription_plans: Vec::new(),
                mcp_oauth_enabled: false,
                enterprise_edition: false,
            },
            SECRET.to_string(),
        );
        let router = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        let mut world = Self {
            _db: db,
            pool,
            project: Uuid::nil(),
            router,
        };
        world.project = world
            .row("Project", json!({ "name": "Acme", "slug": "acme" }))
            .await?;
        Ok(Some(world))
    }

    /// A row of `table` holding `columns`, written as the database holds it: its id. A column
    /// left out takes the table's default.
    pub async fn row(&self, table: &str, columns: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = columns.as_object().cloned().unwrap_or_default();
        row.insert("_id".to_string(), json!(id));
        row.insert("version".to_string(), json!(1));
        let names: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
        let names = names.join(", ");
        let sql = format!(
            r#"INSERT INTO "{table}" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(sqlx::types::Json(Value::Object(row)))
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// Somebody in a team of their own that is given `permissions` over the whole project.
    pub async fn member(&self, permissions: &[&str]) -> TestResult<Member> {
        let project = self.project;
        let name = Uuid::new_v4().to_string();
        let email = format!("{name}@example.com");
        let team = self
            .row(
                "Team",
                json!({ "projectId": project, "name": name, "slug": name }),
            )
            .await?;
        let user = self
            .row(
                "User",
                json!({ "name": "Someone", "email": email, "slug": name, "isMasterAdmin": false }),
            )
            .await?;
        self.row(
            "TeamMember",
            json!({ "projectId": project, "teamId": team, "userId": user, "hasAcceptedInvitation": true }),
        )
        .await?;
        for permission in permissions {
            self.row(
                "TeamPermission",
                json!({
                    "projectId": project, "teamId": team, "permission": permission,
                    "isBlockPermission": false, "scope": "All",
                }),
            )
            .await?;
        }
        let now = chrono::Utc::now();
        let expires = now + chrono::Duration::days(1);
        let session = self
            .row(
                "UserSession",
                json!({
                    "userId": user, "refreshToken": name, "isRevoked": false,
                    "refreshTokenExpiresAt": expires.to_rfc3339(),
                }),
            )
            .await?;
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.to_string(),
                email,
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            now.timestamp() - 1,
            900,
        );
        Ok(Member { user, team, token })
    }

    /// Links two records in the join table `table`: each by its column and its id.
    pub async fn link(
        &self,
        table: &str,
        (first, first_id): (&str, Uuid),
        (second, second_id): (&str, Uuid),
    ) -> TestResult {
        let sql = format!(r#"INSERT INTO "{table}" ("{first}", "{second}") VALUES ($1, $2)"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(first_id)
            .bind(second_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A label of the project.
    pub async fn label(&self, name: &str) -> TestResult<Uuid> {
        self.row(
            "Label",
            json!({ "projectId": self.project, "name": name, "slug": name, "color": "#000000" }),
        )
        .await
    }

    /// Gives `who`'s team `permission` on the records carrying `label` alone.
    pub async fn grant_on_label(&self, who: &Member, permission: &str, label: Uuid) -> TestResult {
        let row = self
            .row(
                "TeamPermission",
                json!({
                    "projectId": self.project, "teamId": who.team, "permission": permission,
                    "isBlockPermission": false, "scope": "Labels",
                }),
            )
            .await?;
        self.link(
            "TeamPermissionLabel",
            ("teamPermissionId", row),
            ("labelId", label),
        )
        .await
    }

    /// Gives `who`'s team `permission` on the records it owns alone.
    pub async fn grant_owned(&self, who: &Member, permission: &str) -> TestResult {
        self.row(
            "TeamPermission",
            json!({
                "projectId": self.project, "teamId": who.team, "permission": permission,
                "isBlockPermission": false, "scope": "Owned",
            }),
        )
        .await?;
        Ok(())
    }

    /// How many rows `table` holds.
    pub async fn count(&self, table: &str) -> TestResult<i64> {
        let sql = format!(r#"SELECT count(*) FROM "{table}" WHERE "deletedAt" IS NULL"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await?)
    }

    /// What the API answers `who`, asked in the project.
    pub async fn ask(
        &self,
        who: &Member,
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<Answer> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("authorization", format!("Bearer {}", who.token))
            .header("tenantid", self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response =
            tokio::time::timeout(ASK_BOUND, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Answer { status, body })
    }
}
