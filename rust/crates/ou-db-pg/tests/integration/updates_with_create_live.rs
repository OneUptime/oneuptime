//! Updates that go with a create ([`OnCreate::updates`]) over a real PostgreSQL (`OU_TEST_PG_URL`):
//! the record and all of them are written, or nothing is.

use async_trait::async_trait;
use ou_db_pg::{
    DbError, FailedStatement, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
    UpdateBy,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const LAST_TEAM: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222222);

/// What happened, in its order.
type Log = Arc<Mutex<Vec<String>>>;

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::BadData(format!("no table {name}")))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A team's hooks: a new team says in the last one, and in its project, that it came after it.
struct TeamHooks(Log);

#[async_trait]
impl ModelHooks for TeamHooks {
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let name = on_create.create_by.data.get("name").cloned();
        let root = InteractionProps::root();
        let followed = row(json!({ "description": name }));
        let renamed = row(json!({ "name": name }));
        on_create.updates = vec![
            (
                ctx.table,
                UpdateBy::by_id(LAST_TEAM, followed, root.clone()),
            ),
            (table("Project")?, UpdateBy::by_id(PROJECT, renamed, root)),
        ];
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.0.lock().push("team created".to_string());
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_create: Option<&mut OnCreate>,
        statement: FailedStatement,
    ) {
        let log = format!("team failed: {:?}", statement.failed_step);
        self.0.lock().push(log);
    }
}

/// A project's hooks: they refuse one name, and one fails once its row is written.
struct ProjectHooks(Log);

#[async_trait]
impl ModelHooks for ProjectHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.get("name") == Some(&json!("Refused")) {
            return Err(DbError::BadData("not this name".to_string()));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let log = format!("project updated: {}", updated_ids == [PROJECT]);
        self.0.lock().push(log);
        if on_update.update_by.data.get("name") == Some(&json!("Late")) {
            return Err(DbError::BadData("something after it".to_string()));
        }
        Ok(())
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        statement: FailedStatement,
    ) {
        self.0.lock().push(format!(
            "project failed: {:?}, handed back: {}",
            statement.failed_step,
            on_update.is_some()
        ));
    }
}

struct World {
    pool: PgPool,
    service: PgService,
    audit: Arc<RecordingAuditEmitter>,
    log: Log,
}

impl World {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        for sql in [
            format!(
                r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"#
            ),
            format!(
                r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ('{LAST_TEAM}', 1, '{PROJECT}', 'Last', 'last')"#
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        }
        let log = Log::default();
        let audit = Arc::new(RecordingAuditEmitter::default());
        let mut hooks = PgHookRegistry::new();
        hooks.register("Team", Arc::new(TeamHooks(log.clone())))?;
        hooks.register("Project", Arc::new(ProjectHooks(log.clone())))?;
        let config = PgServiceConfig {
            hooks,
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
        Ok(Self {
            pool,
            service,
            audit,
            log,
        })
    }

    async fn create_team(&self, name: &str) -> Result<PgRow, DbError> {
        let data = row(json!({ "name": name, "projectId": PROJECT }));
        let root = InteractionProps::root();
        let created = self.service.create(table("Team")?, data, &root, vec![]);
        created.await.map(|created| created.record)
    }

    /// The names of the teams, what the last one's description says, and the project's name.
    async fn stands(&self) -> Result<(Vec<String>, Option<String>, String), sqlx::Error> {
        let teams = sqlx::query_scalar(r#"SELECT name FROM "Team" ORDER BY name"#);
        let last = sqlx::query_scalar(r#"SELECT description FROM "Team" WHERE _id = $1"#);
        let project = sqlx::query_scalar(r#"SELECT name FROM "Project" WHERE _id = $1"#);
        Ok((
            teams.fetch_all(&self.pool).await?,
            last.bind(LAST_TEAM).fetch_one(&self.pool).await?,
            project.bind(PROJECT).fetch_one(&self.pool).await?,
        ))
    }

    /// Lets the next write of `table`'s rows fail, once.
    async fn fail_next(&self, table: &str, operation: &str) -> Result<(), sqlx::Error> {
        let sql = format!(
            r#"CREATE SEQUENCE IF NOT EXISTS fails;
               ALTER SEQUENCE fails RESTART;
               CREATE OR REPLACE FUNCTION fail_once() RETURNS trigger AS $$
               BEGIN
                 IF nextval('fails') = 1 THEN RAISE EXCEPTION 'the write failed'; END IF;
                 RETURN NEW;
               END $$ LANGUAGE plpgsql;
               CREATE OR REPLACE TRIGGER fail_once BEFORE {operation} ON "{table}"
                 FOR EACH ROW EXECUTE FUNCTION fail_once();"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
            .map(|_| ())
    }
}

fn after(teams: &[&str], name: &str) -> (Vec<String>, Option<String>, String) {
    let teams = teams.iter().map(ToString::to_string).collect();
    (teams, Some(name.to_string()), name.to_string())
}

#[tokio::test]
async fn a_record_and_the_updates_that_go_with_it_are_written_together_or_not_at_all() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let as_before = (vec!["Last".to_string()], None, "Acme".to_string());

    // The row's own write fails, then that of each update: nothing of it stays, and the hooks of
    // each table hear of it.
    for (table, operation) in [
        ("Team", "INSERT"),
        ("Team", "UPDATE"),
        ("Project", "UPDATE"),
    ] {
        world.fail_next(table, operation).await?;
        let failed = world.create_team("SRE").await;
        assert!(
            matches!(&failed, Err(error) if error.to_string().contains("the write failed")),
            "{table} {operation}: {failed:?}"
        );
        assert_eq!(world.stands().await?, as_before, "{table} {operation}");
        let heard = std::mem::take(&mut *world.log.lock());
        let project_failed = "project failed: Write, handed back: true";
        assert_eq!(heard, [project_failed, "team failed: Write"]);
        assert!(world.audit.events().is_empty() && world.audit.updates().is_empty());
        // The trigger is let go of before the next one is set.
        let drop = format!(r#"DROP TRIGGER fail_once ON "{table}""#);
        sqlx::raw_sql(sqlx::AssertSqlSafe(drop))
            .execute(&world.pool)
            .await?;
    }

    // The same create goes through at the next try, and what follows on each write runs once, the
    // updates' before the record's own.
    world.create_team("SRE").await?;
    assert_eq!(world.stands().await?, after(&["Last", "SRE"], "SRE"));
    let heard = std::mem::take(&mut *world.log.lock());
    assert_eq!(heard, ["project updated: true", "team created"]);
    let created: Vec<String> = world
        .audit
        .events()
        .iter()
        .map(|e| e.table_name.clone())
        .collect();
    assert_eq!(created, ["Team"]);
    let updated = world.audit.updates();
    let mut updated: Vec<&str> = updated
        .iter()
        .map(|u| u.event.table_name.as_str())
        .collect();
    updated.sort_unstable();
    assert_eq!(updated, ["Project", "Team"]);
    Ok(())
}

#[tokio::test]
async fn an_update_that_is_refused_refuses_the_create_and_one_that_fails_later_does_not(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;

    let refused = world.create_team("Refused").await;
    assert_eq!(refused, Err(DbError::BadData("not this name".to_string())));
    let as_before = (vec!["Last".to_string()], None, "Acme".to_string());
    assert_eq!(world.stands().await?, as_before);
    let heard = std::mem::take(&mut *world.log.lock());
    assert_eq!(
        heard,
        [
            "project failed: AroundWrite, handed back: false",
            "team failed: AroundWrite"
        ]
    );

    // What comes after the writes no longer undoes them, and does not keep the record from what
    // follows on it.
    world.create_team("Late").await?;
    assert_eq!(world.stands().await?, after(&["Last", "Late"], "Late"));
    let heard = std::mem::take(&mut *world.log.lock());
    assert_eq!(
        heard,
        [
            "project updated: true",
            "project failed: AroundWrite, handed back: true",
            "team created"
        ]
    );
    Ok(())
}
