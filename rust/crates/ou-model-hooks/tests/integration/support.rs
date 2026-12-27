//! What tests of hooks over several tables share: a project and its owner on a PostgreSQL
//! database of its own, written through a service with this crate's hooks.

use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, MoveInListResult, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, RbacEngine, RecordingAuditEmitter, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::fmt::Debug;
use std::sync::Arc;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A project with its owner, and what its writes left behind.
pub struct World {
    _db: TestPgDatabase,
    pub pool: PgPool,
    pub svc: PgService,
    pub cache: Arc<LocalCacheBackend>,
    pub audit: Arc<RecordingAuditEmitter>,
    pub project: Uuid,
    pub owner: Uuid,
    pub team: Uuid,
}

impl World {
    /// A world on a database of its own, or nothing where no PostgreSQL is configured.
    pub async fn new() -> TestResult<Option<Self>> {
        Self::with(|deps| deps).await
    }

    /// The same, with hooks that `change` gives more to work with.
    pub async fn with(
        change: impl FnOnce(ModelHookDeps) -> ModelHookDeps,
    ) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let audit = Arc::new(RecordingAuditEmitter::default());
        let deps = change(
            ModelHookDeps::new()
                .with_postgres(pool.clone())
                .with_cache(cache.clone()),
        );
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps)?;
        let config = PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(deps.billing_enabled),
            hooks,
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        };
        let mut world = Self {
            _db: db,
            svc: PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config),
            pool,
            cache,
            audit,
            project: Uuid::nil(),
            owner: Uuid::nil(),
            team: Uuid::nil(),
        };
        world.project = world.add_project("Acme").await?;
        world.team = world
            .insert("Team", json!({"name": "Responders", "slug": "responders"}))
            .await?;
        world.owner = world.add_member("ada").await?;
        Ok(Some(world))
    }

    pub async fn add_project(&self, name: &str) -> TestResult<Uuid> {
        let slug = format!("{name}-{}", Uuid::new_v4().simple());
        self.insert("Project", json!({"name": name, "slug": slug}))
            .await
    }

    pub async fn add_user(&self, name: &str) -> TestResult<Uuid> {
        let email = format!("{name}-{}@example.com", Uuid::new_v4().simple());
        self.insert("User", json!({"name": name, "email": email, "slug": email}))
            .await
    }

    /// A person in the project's team.
    pub async fn add_member(&self, name: &str) -> TestResult<Uuid> {
        let user = self.add_user(name).await?;
        self.insert(
            "TeamMember",
            json!({"teamId": self.team, "userId": user, "hasAcceptedInvitation": true}),
        )
        .await?;
        Ok(user)
    }

    /// The project's owner, in the Dashboard.
    pub fn as_owner(&self) -> InteractionProps {
        self.as_person(self.owner, "ProjectOwner")
    }

    /// A person of the project with one permission, in the Dashboard.
    pub fn as_person(&self, user: Uuid, permission: &str) -> InteractionProps {
        let project = self.project.to_string();
        let mut props = InteractionProps::for_user(user.to_string(), Some(&project));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        });
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// An API key of the project that may do what its owner may.
    pub fn as_api_key(&self) -> InteractionProps {
        let mut props = self.as_owner();
        props.user_id = None;
        props.user_global_access_permission = None;
        props.user_type = UserType::Api;
        props.api_key_id = Some(Uuid::new_v4().to_string());
        props
    }

    /// A row as it stands, with no hook run and no permission asked. It is the project's, where
    /// it does not say otherwise and the table keeps rows of projects.
    pub async fn insert(&self, table_name: &str, mut row: Value) -> TestResult<Uuid> {
        let has_project = table(table_name)?.find_column("projectId").is_some();
        if has_project && !self.project.is_nil() && row.get("projectId").is_none() {
            row["projectId"] = json!(self.project);
        }
        let created = self
            .create(table_name, row, &InteractionProps::root_no_hooks())
            .await;
        created.map_err(|err| format!("a {table_name}: {err}").into())
    }

    pub async fn create(
        &self,
        table_name: &str,
        row: Value,
        props: &InteractionProps,
    ) -> Result<Uuid, DbError> {
        self.create_with(table_name, row, json!({}), props).await
    }

    /// The same, with what the write says beside its row (`miscDataProps`).
    pub async fn create_with(
        &self,
        table_name: &str,
        row: Value,
        misc: Value,
        props: &InteractionProps,
    ) -> Result<Uuid, DbError> {
        let mut create_by = CreateBy::new(object(row)?, props.clone());
        create_by.misc_data_props = object(misc)?;
        let created = self.svc.create_with(table(table_name)?, create_by).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        id.and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database(format!("a new {table_name} has no id")))
    }

    /// Writes `data` to every row of `ids`, by one update.
    pub async fn update(
        &self,
        table_name: &str,
        ids: &[Uuid],
        data: Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        self.update_with(table_name, ids, data, json!({}), props)
            .await
    }

    /// The same, with what the write says beside its data (`miscDataProps`).
    pub async fn update_with(
        &self,
        table_name: &str,
        ids: &[Uuid],
        data: Value,
        misc: Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let mut update_by = UpdateBy::new(rows(ids), object(data)?, props.clone());
        update_by.misc_data_props = object(misc)?;
        self.svc.update_by(table(table_name)?, update_by).await
    }

    /// Writes `data` to the first of the rows of `ids` alone, as OneUptime.
    pub async fn update_first(
        &self,
        table_name: &str,
        ids: &[Uuid],
        data: Value,
    ) -> Result<u64, DbError> {
        let root = InteractionProps::root();
        self.svc
            .update_one_by(table(table_name)?, rows(ids), object(data)?, &root)
            .await
    }

    /// Deletes every row of `ids`, by one delete.
    pub async fn delete(
        &self,
        table_name: &str,
        ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let delete_by = DeleteBy::new(rows(ids), props.clone());
        self.svc.delete_by(table(table_name)?, delete_by).await
    }

    pub async fn move_in_list(
        &self,
        table_name: &str,
        id: Uuid,
        to_the_place_of: Uuid,
        props: &InteractionProps,
    ) -> Result<MoveInListResult, DbError> {
        self.svc
            .move_in_list(table(table_name)?, id, to_the_place_of, props)
            .await
    }

    /// The row `id` as it is stored, deleted or not.
    pub async fn row(&self, table_name: &str, id: Uuid) -> TestResult<Value> {
        let sql = format!(r#"SELECT to_jsonb(r) FROM "{table_name}" r WHERE "_id" = $1"#);
        let row = sqlx::query_scalar(AssertSqlSafe(sql)).bind(id);
        Ok(row.fetch_one(&self.pool).await?)
    }

    /// What is stored in one column of each row of `ids`.
    pub async fn stored(
        &self,
        table_name: &str,
        column: &str,
        ids: &[Uuid],
    ) -> TestResult<Vec<Value>> {
        let mut stored = Vec::new();
        for id in ids {
            stored.push(self.row(table_name, *id).await?[column].clone());
        }
        Ok(stored)
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("there is no table {name}")))
}

fn object(row: Value) -> Result<Map<String, Value>, DbError> {
    match row {
        Value::Object(row) => Ok(row),
        other => Err(DbError::Database(format!("{other} is not a row"))),
    }
}

fn rows(ids: &[Uuid]) -> Map<String, Value> {
    Map::from_iter([(
        "_id".to_string(),
        json!({"_type": "Includes", "value": ids}),
    )])
}

/// The sentence a write was refused with as a bad request, or what else came of it.
pub fn refusal<T: Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(sentence)) => sentence,
        other => format!("not refused as a bad request: {other:?}"),
    }
}
