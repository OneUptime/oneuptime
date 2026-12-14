//! What the tests share: a database copied from Node's baseline with a `PgService` on it,
//! the rows the tests name written as Node writes them, and what the code logs.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete, OnUpdate,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tracing::subscriber::DefaultGuard;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
pub const OTHER_PROJECT: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

/// A database of the test's own, and the service the code under test is handed.
pub struct Db {
    _database: TestPgDatabase,
    pub pool: PgPool,
    pub service: Arc<PgService>,
}

impl Db {
    /// A fresh database with `hooks` run by its service, or `None` when there is no
    /// PostgreSQL to test on.
    pub async fn fresh(hooks: PgHookRegistry) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: ["code", "host", "tests"].join("-"),
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        Ok(Some(Self {
            _database: database,
            pool,
            service,
        }))
    }

    /// Writes the project `id`, holding the GitHub App installation `installation_id`.
    pub async fn add_project(&self, id: Uuid, installation_id: Option<&str>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId") VALUES ($1, 1, 'Acme', $2, $3)"#,
        )
        .bind(id)
        .bind(format!("acme-{id}"))
        .bind(installation_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Writes a connection of `project` through the service, as Node's connect routes write
    /// one (its credentials encrypted by the column); returns its id.
    pub async fn add_connection(
        &self,
        project: Uuid,
        credentials: &str,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let row = json!({
            "_id": id.to_string(),
            "projectId": project.to_string(),
            "provider": "GitLab",
            "hostUrl": "https://gitlab.example.com",
            "hostProduct": "GitLab",
            "accountLogin": "ada",
            "credentials": credentials,
            "credentialHint": "0001",
            "isReachableFromServer": true,
        });
        let row: Map<String, Value> = row.as_object().cloned().unwrap_or_default();
        self.service
            .create(
                table("CodeRepositoryConnection")?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(id)
    }

    /// Writes a repository of `project` reached with the connection `connection`.
    pub async fn add_repository(&self, project: Uuid, connection: Option<Uuid>) -> TestResult {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId") VALUES ($1, 1, $2, 'App', $3, 'GitLab', 'acme', 'app', $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(format!("app-{id}"))
        .bind(connection)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The connection `id`'s columns as stored, or `None` once it is deleted.
    pub async fn connection_row(
        &self,
        id: Uuid,
    ) -> Result<Option<Map<String, Value>>, Box<dyn std::error::Error>> {
        let row: Option<(Value,)> = sqlx::query_as(
            r#"SELECT row_to_json(c) FROM "CodeRepositoryConnection" c WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|(row,)| row.as_object().cloned()))
    }
}

/// The table `name`.
pub fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name).ok_or_else(|| DbError::Database(name.to_string()))
}

/// Hooks of the connection table that refuse every write to the rows they name, as a
/// database that fails a write does.
#[derive(Debug, Default)]
pub struct RefusedWrites {
    pub ids: Vec<Uuid>,
}

impl RefusedWrites {
    /// A registry whose connection table refuses writes to `ids`.
    pub fn registry(ids: Vec<Uuid>) -> Result<PgHookRegistry, Box<dyn std::error::Error>> {
        let mut registry = PgHookRegistry::new();
        registry.register("CodeRepositoryConnection", Arc::new(Self { ids }))?;
        Ok(registry)
    }

    fn refuses(&self, query: &Map<String, Value>) -> Result<(), DbError> {
        let named = query
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        match named.filter(|id| self.ids.contains(id)) {
            Some(id) => Err(DbError::BadData(format!(
                "The database refused to write {id}."
            ))),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl ModelHooks for RefusedWrites {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.refuses(&update_by.query)?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.refuses(&delete_by.query)?;
        Ok(OnDelete::new(delete_by))
    }
}

/// The lines logged on the test's thread since it started.
#[derive(Clone, Default)]
pub struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logged {
    /// Keeps what is logged on this thread until the guard is dropped.
    pub fn start() -> (Self, DefaultGuard) {
        let logged = Self::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        (logged, tracing::subscriber::set_default(subscriber))
    }

    /// The lines logged so far.
    pub fn lines(&self) -> Vec<String> {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_string)
            .collect()
    }
}
