//! What the Data Observability and Data Security hooks' tests share: a `PgService` on a
//! database copied from Node's baseline, running the hooks as the server registers them, the
//! people who write, and readers of what the writes left behind.

use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_code_host::linked_pull_requests::LinkedPullRequestStates;
use ou_db_pg::{
    AuditEmitter, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// Another project, whose rows no write of the first touches.
pub const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
/// A Project Admin of the project.
pub const ADA: &str = "44444444-4444-4444-8444-444444444444";

/// A `PgService` on a fresh database, running the hooks of `security_data_hooks`, and what
/// it reaches.
pub struct Harness {
    _database: ou_testkit::TestPgDatabase,
    pub pool: PgPool,
    pub cache: Arc<LocalCacheBackend>,
    pub service: PgService,
    /// What the writes told the audit log.
    pub audit: Arc<RecordingAuditEmitter>,
}

impl Harness {
    /// A harness, or none when no test PostgreSQL is configured.
    pub async fn start() -> TestResult<Option<Self>> {
        Self::start_with(None).await
    }

    /// A harness whose hooks read a linked pull request's state through `hosts`, as the server's
    /// read it through each repository's connection.
    pub async fn start_reading_pull_requests(
        hosts: Arc<dyn LinkedPullRequestStates>,
    ) -> TestResult<Option<Self>> {
        Self::start_with(Some(hosts)).await
    }

    async fn start_with(
        hosts: Option<Arc<dyn LinkedPullRequestStates>>,
    ) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        for (project, name) in [(PROJECT, "acme"), (OTHER_PROJECT, "other")] {
            sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $2, $2)"#)
                .bind(project)
                .bind(name)
                .execute(&pool)
                .await?;
        }
        sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, 'ada@example.com', 'ada')"#)
            .bind(ADA)
            .execute(&pool)
            .await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        let mut deps = SecurityDataHookDeps::new(
            Some(pool.clone()),
            Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        );
        if let Some(hosts) = hosts {
            deps = deps.with_linked_pull_requests(hosts);
        }
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps)?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                audit_emitter: Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
                ..PgServiceConfig::default()
            },
        );
        Ok(Some(Self {
            _database: database,
            pool,
            cache,
            service,
            audit,
        }))
    }

    /// Creates a `table` row of `data` as `props`; its id.
    pub async fn create(
        &self,
        table: &str,
        data: Value,
        props: &InteractionProps,
    ) -> Result<String, DbError> {
        let created = self
            .service
            .create(table_of(table)?, object(data), props, Vec::new())
            .await?;
        Ok(created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Updates the `table` row `id` with `data` as `props`; how many rows it wrote.
    pub async fn update(
        &self,
        table: &str,
        id: &str,
        data: Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
        self.service
            .update_one_by_id(table_of(table)?, id, object(data), None, props)
            .await
    }

    /// Deletes the `table` row `id` as `props`; how many rows it deleted.
    pub async fn delete(
        &self,
        table: &str,
        id: &str,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
        self.service
            .delete_by(table_of(table)?, DeleteBy::by_id(id, props.clone()))
            .await
    }

    /// The `table` row `id` as PostgreSQL holds it, deleted or not.
    pub async fn row(&self, table: &str, id: &str) -> TestResult<PgRow> {
        let sql =
            format!(r#"SELECT row_to_json(t)::jsonb FROM "{table}" t WHERE "_id" = $1::uuid"#);
        let (row,): (Value,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(object(row))
    }

    /// Whether the `table` row `id` is there.
    pub async fn exists(&self, table: &str, id: &str) -> TestResult<bool> {
        let sql = format!(r#"SELECT EXISTS (SELECT 1 FROM "{table}" WHERE "_id" = $1::uuid)"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// How many `table` rows there are, deleted or not.
    pub async fn count(&self, table: &str) -> TestResult<i64> {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}""#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(&self.pool)
            .await?)
    }

    /// The jobs queued: each one's key, payload and how long it waits, in seconds.
    pub async fn jobs(&self) -> TestResult<Vec<(Option<String>, Value, f64)>> {
        Ok(sqlx::query_as(
            r#"SELECT "waiting_dedup_key", "payload", EXTRACT(EPOCH FROM ("available_at" - "created_at"))::float8 FROM "ou_jobs" ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// An alert that the issue `issue` raised, linked on it.
    pub async fn raise_alert(&self, issue: &str) -> TestResult {
        let (alert, state, severity) = (new_id(), new_id(), new_id());
        self.exec(
            r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState") VALUES ($1::uuid, 1, $2::uuid, 'Identified', '#000000', 1, true)"##,
            &[&state, PROJECT],
        )
        .await?;
        self.exec(
            r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1::uuid, 1, $2::uuid, 'Critical', $1, '#000000', 1)"##,
            &[&severity, PROJECT],
        )
        .await?;
        self.exec(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertSeverityId", "currentAlertStateId", "seriesFingerprint") VALUES ($1::uuid, 1, $2::uuid, 'x', $3::uuid, $4::uuid, $5)"#,
            &[&alert, PROJECT, &severity, &state, &format!("data-security-issue:{issue}")],
        )
        .await?;
        self.exec(
            r#"UPDATE "DataSecurityIssue" SET "alertId" = $1::uuid WHERE "_id" = $2::uuid"#,
            &[&alert, issue],
        )
        .await
    }

    /// The issues whose alerts the jobs queued so far resolve, and why.
    pub async fn ended_alerts(&self) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT issue->>'issueId', issue->>'why' FROM "ou_jobs",
                      jsonb_array_elements("payload"->'data'->'issues') issue
               WHERE "payload"->>'jobName' = 'DataSecurity:IssuesClosed'
               ORDER BY issue->>'why'"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Forgets the jobs queued so far.
    pub async fn clear_jobs(&self) -> TestResult {
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Runs `sql` as the test's own fixture, binding each of `binds` as text.
    pub async fn exec(&self, sql: &str, binds: &[&str]) -> TestResult {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for bind in binds {
            query = query.bind(*bind);
        }
        query.execute(&self.pool).await?;
        Ok(())
    }
}

pub fn table_of(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("no table {name}")))
}

/// An object from JSON.
pub fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The refusal `result` holds, in its words.
pub fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused in words: {other:?}"),
    }
}

/// `user`, signed in to the project, holding `permissions` there.
pub fn person(user: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .copied()
                .map(UserPermission::allow)
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A Project Admin of the project.
pub fn admin() -> InteractionProps {
    person(ADA, &["ProjectAdmin"])
}

/// OneUptime itself, writing for the project.
pub fn oneuptime() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(PROJECT.to_string());
    props
}

pub fn text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// A new id, as text.
pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}
