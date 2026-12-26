//! Updates that go with a create or a delete ([`OnCreate::updates`], [`OnDelete::updates`]), and
//! the server's own writes that go with a create ([`CreateBy::writes`]), over a real PostgreSQL
//! (`OU_TEST_PG_URL`): all of it is written, or nothing is.

use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, FailedStatement, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    RecordingAuditEmitter, SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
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

/// A team's hooks: the last team, and the project, say which team came after it, and that one is
/// gone.
struct TeamHooks(Log);

/// The last team and the project say `name`.
fn say(name: &Value) -> Result<Vec<(&'static PgTableDescriptor, UpdateBy)>, DbError> {
    let root = InteractionProps::root();
    let followed = row(json!({ "description": name }));
    let renamed = row(json!({ "name": name }));
    Ok(vec![
        (
            table("Team")?,
            UpdateBy::by_id(LAST_TEAM, followed, root.clone()),
        ),
        (table("Project")?, UpdateBy::by_id(PROJECT, renamed, root)),
    ])
}

#[async_trait]
impl ModelHooks for TeamHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create.updates = say(&on_create.create_by.data["name"])?;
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

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut on_delete = OnDelete::new(delete_by);
        on_delete.updates = say(&json!("One is gone"))?;
        Ok(on_delete)
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let log = format!("teams deleted: {}", deleted_ids.len());
        self.0.lock().push(log);
        Ok(())
    }

    async fn on_delete_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_delete: Option<&mut OnDelete>,
        statement: FailedStatement,
    ) {
        let log = format!("team stays: {:?}", statement.failed_step);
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

/// A label that is written with a new team, of its id and name.
#[derive(Debug)]
struct LabelOfTeam;

#[async_trait]
impl WritesWithRecord for LabelOfTeam {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "name"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        if !before.is_empty() {
            return Err(DbError::BadData(format!("it was {before:?}")));
        }
        let of_team = |column: &str| after.get(column).and_then(Value::as_str);
        sqlx::query(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
               VALUES ($1::uuid, 1, $2, $3, $3, '#000000')"#,
        )
        .bind(of_team("_id"))
        .bind(PROJECT)
        .bind(of_team("name"))
        .execute(connection)
        .await
        .map(drop)
        .map_err(|error| DbError::Database(error.to_string()))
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

    async fn delete_team(&self, team: Uuid) -> Result<u64, DbError> {
        let delete_by = DeleteBy::by_id(team, InteractionProps::root());
        self.service.delete_by(table("Team")?, delete_by).await
    }

    /// Lets go of what [`Self::fail_next`] set.
    async fn let_go(&self, table: &str) -> Result<(), sqlx::Error> {
        let sql = format!(r#"DROP TRIGGER fail_once ON "{table}""#);
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
            .map(|_| ())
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
        world.let_go(table).await?;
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
async fn what_the_server_writes_with_a_new_record_is_there_with_it_or_neither_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let create = || async {
        let data = row(json!({ "name": "SRE", "projectId": PROJECT }));
        let mut create_by = CreateBy::new(data, InteractionProps::root());
        create_by.writes.push(Arc::new(LabelOfTeam));
        let created = world.service.create_with(table("Team")?, create_by).await?;
        Ok::<_, DbError>(created.record)
    };
    let labels = || async {
        sqlx::query_as::<_, (String, String)>(r#"SELECT _id::text, name FROM "Label""#)
            .fetch_all(&world.pool)
            .await
    };

    world.fail_next("Label", "INSERT").await?;
    let failed = create().await;
    assert!(
        matches!(&failed, Err(error) if error.to_string().contains("the write failed")),
        "{failed:?}"
    );
    assert_eq!(
        world.stands().await?,
        (vec!["Last".to_string()], None, "Acme".to_string())
    );
    assert!(labels().await?.is_empty());

    let team = create().await?;
    assert_eq!(world.stands().await?, after(&["Last", "SRE"], "SRE"));
    let id = team["_id"].as_str().unwrap_or_default().to_string();
    assert_eq!(labels().await?, [(id, "SRE".to_string())]);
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

#[tokio::test]
async fn a_delete_and_the_updates_that_go_with_it_are_written_together_or_not_at_all() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let team = world.create_team("SRE").await?;
    let team = Uuid::parse_str(team["_id"].as_str().unwrap_or_default())?;
    let as_before = after(&["Last", "SRE"], "SRE");
    world.log.lock().clear();
    let told = || (world.audit.events().len(), world.audit.updates().len());
    let told_before = told();

    // The delete itself fails, then each update: the team stays, and nothing is written.
    for (table, operation) in [
        ("Team", "DELETE"),
        ("Team", "UPDATE"),
        ("Project", "UPDATE"),
    ] {
        world.fail_next(table, operation).await?;
        let failed = world.delete_team(team).await;
        assert!(
            matches!(&failed, Err(error) if error.to_string().contains("the write failed")),
            "{table} {operation}: {failed:?}"
        );
        assert_eq!(world.stands().await?, as_before, "{table} {operation}");
        let heard = std::mem::take(&mut *world.log.lock());
        let project_failed = "project failed: Write, handed back: true";
        assert_eq!(heard, [project_failed, "team stays: Write"]);
        assert_eq!(told(), told_before);
        world.let_go(table).await?;
    }

    // The same delete goes through at the next try, and what follows on each write runs once, the
    // updates' before the delete's own.
    assert_eq!(world.delete_team(team).await?, 1);
    assert_eq!(world.stands().await?, after(&["Last"], "One is gone"));
    let heard = std::mem::take(&mut *world.log.lock());
    assert_eq!(heard, ["project updated: true", "teams deleted: 1"]);
    let (deleted, updated) = told_before;
    assert_eq!(told(), (deleted + 1, updated + 2));

    // One that finds nothing to delete writes none of its updates.
    sqlx::query(r#"UPDATE "Project" SET name = 'Acme'"#)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.delete_team(team).await?, 0);
    let (_, _, project) = world.stands().await?;
    assert_eq!(project, "Acme");
    assert_eq!(told(), (deleted + 1, updated + 2));
    Ok(())
}
