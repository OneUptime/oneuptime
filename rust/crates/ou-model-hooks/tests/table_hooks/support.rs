//! The API over this crate's hooks and a database of the test's own, and the project whose
//! owner asks it.

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    relation_id, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The longest one request may take before the test gives up on it.
const ASK_BOUND: Duration = Duration::from_secs(60);

/// The API, its database, and the project whose owner asks it.
pub struct Api {
    _database: TestPgDatabase,
    pub pool: PgPool,
    /// The service the API asks, for what the server's own code - a workflow - asks it.
    pub service: PgService,
    router: Router,
    auth: Arc<InMemoryAuthResolver>,
    pub project: Uuid,
    /// The project's owner, and their session.
    pub owner: Uuid,
    session: String,
}

/// What the owner of a project may do: everything in it, and what is their own.
fn owner_grants(project: Uuid) -> (UserGlobalAccessPermission, UserTenantAccessPermission) {
    (
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    )
}

/// An answer: its status and its body.
pub type Answer = (StatusCode, Value);

/// The refusal an answer gives: its status and what it says.
pub fn refusal(answer: &Answer) -> (StatusCode, &str) {
    (answer.0, answer.1["message"].as_str().unwrap_or_default())
}

/// `data`, refused as bad data in these words.
pub const fn bad_data(message: &str) -> (StatusCode, &str) {
    (StatusCode::BAD_REQUEST, message)
}

impl Api {
    /// The API over a new database with one project; `None` without a PostgreSQL to test on.
    pub async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::new().with_postgres(pool.clone()),
        )?;
        let service_config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            service_config.clone(),
        );
        let auth = Arc::new(InMemoryAuthResolver::new("table-hooks"));
        let router = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::clone(&auth) as _,
            service_config,
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        let mut api = Self {
            _database: database,
            pool,
            service,
            router,
            auth,
            project: Uuid::nil(),
            owner: Uuid::nil(),
            session: String::new(),
        };
        (api.project, api.owner, api.session) = api.project_of_its_own("Acme").await?;
        Ok(Some(api))
    }

    /// A project named `name`, its owner, and their session.
    pub async fn project_of_its_own(&self, name: &str) -> TestResult<(Uuid, Uuid, String)> {
        let (project, owner) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(project)
        .bind(name)
        .bind(project.simple().to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Olga Owner', $2, $3)"#,
        )
        .bind(owner)
        .bind(format!("{}@example.com", owner.simple()))
        .bind(owner.simple().to_string())
        .execute(&self.pool)
        .await?;
        self.auth.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let (anywhere, in_project) = owner_grants(project);
        self.auth
            .set_user_global_permissions(owner.to_string(), anywhere);
        self.auth.set_user_tenant_permissions(
            owner.to_string(),
            project.to_string(),
            in_project,
            Vec::new(),
        );
        let session = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: owner.to_string(),
            session_id: Some(format!("session-{owner}")),
            is_master_admin: false,
            exp: None,
        })?;
        Ok((project, owner, session))
    }

    /// Who the project's owner is to the service, as a workflow of theirs asks it.
    pub fn as_owner(&self) -> InteractionProps {
        let project = self.project.to_string();
        let (anywhere, in_project) = owner_grants(self.project);
        let mut props = InteractionProps::for_user(self.owner.to_string(), Some(project.clone()));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_global_access_permission = Some(anywhere);
        props.user_tenant_access_permission = HashMap::from([(project, in_project)]);
        props
    }

    /// A row of `table` in the project, written to the database as it is: one no check has
    /// read. Its id.
    pub async fn written(&self, table: &str, data: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = json!({ "_id": id, "version": 1, "projectId": self.project });
        if let (Some(row), Some(data)) = (row.as_object_mut(), data.as_object()) {
            row.extend(data.clone());
        }
        let columns: Vec<String> = row
            .as_object()
            .into_iter()
            .flat_map(|row| row.keys())
            .map(|column| format!("\"{column}\""))
            .collect();
        let columns = columns.join(", ");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(row)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// What the API answers `session`'s `method` request of `/api/<path>` in `project`.
    pub async fn ask_as(
        &self,
        (project, session): (Uuid, &str),
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<Answer> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("authorization", format!("Bearer {session}"))
            .header("tenantid", project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response =
            tokio::time::timeout(ASK_BOUND, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// What the API answers the project's owner, who adds `data` to `table_path`.
    pub async fn add(&self, table_path: &str, data: Value) -> TestResult<Answer> {
        self.ask_as(
            (self.project, &self.session),
            Method::POST,
            table_path,
            json!({ "data": data }),
        )
        .await
    }

    /// As [`Self::add`], of a record that is taken: its id.
    pub async fn added(&self, table_path: &str, data: Value) -> TestResult<Uuid> {
        let (status, answer) = self.add(table_path, data).await?;
        if status != StatusCode::OK {
            return Err(format!("{table_path} answered {status}: {answer}").into());
        }
        let id = relation_id::read(&answer["_id"]).ok_or("the created record has no id")?;
        Ok(Uuid::parse_str(&id)?)
    }

    /// What the API answers the project's owner, who changes record `id` of `table_path`.
    pub async fn edit(&self, table_path: &str, id: Uuid, data: Value) -> TestResult<Answer> {
        self.ask_as(
            (self.project, &self.session),
            Method::PUT,
            &format!("{table_path}/{id}"),
            json!({ "data": data }),
        )
        .await
    }

    /// What the API answers the project's owner, who deletes record `id` of `table_path`.
    pub async fn remove(&self, table_path: &str, id: Uuid) -> TestResult<Answer> {
        self.ask_as(
            (self.project, &self.session),
            Method::DELETE,
            &format!("{table_path}/{id}"),
            Value::Null,
        )
        .await
    }

    /// `column` of record `id` of `table`, as JSON.
    pub async fn saved(&self, table: &str, id: Uuid, column: &str) -> TestResult<Value> {
        let sql = format!(r#"SELECT to_jsonb("{column}") FROM "{table}" WHERE "_id" = $1"#);
        let value: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(value.unwrap_or(Value::Null))
    }

    /// A RUM application of the project.
    pub async fn rum_application(&self) -> TestResult<Uuid> {
        self.written(
            "RumApplication",
            json!({ "name": "Shop", "slug": "shop", "appIdentifier": "shop" }),
        )
        .await
    }
}
