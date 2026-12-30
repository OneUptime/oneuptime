//! A model's hooks over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a hook writes and reads other
//! tables through the service its write runs through, and hears of a write PostgreSQL refuses.

use async_trait::async_trait;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::record_rows::RowWithRecord;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FailedStatement, FindBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, ProjectReferenceWrite, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission, WriteStep,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::BadData(format!("no table {name}")))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn project_owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A team's hooks: its creator joins it, and its members leave with it.
#[derive(Default)]
struct TeamHooks {
    failures: Mutex<Vec<(String, FailedStatement, bool)>>,
}

#[async_trait]
impl ModelHooks for TeamHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = create_by
            .data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        create_by.data.insert(
            "description".to_string(),
            Value::String(format!("The {name} team")),
        );
        let creator = create_by.props.user_id.clone();
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(creator),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(Some(creator)) = on_create.carry_forward.get::<Option<String>>() else {
            return Ok(created);
        };
        let member = row(json!({
            "teamId": created.get("_id"),
            "projectId": created.get("projectId"),
            "userId": creator,
            "hasAcceptedInvitation": true,
        }));
        ctx.service
            .create_with(
                table("TeamMember")?,
                CreateBy::new(member, InteractionProps::root()),
            )
            .await?;
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        error: &DbError,
        on_create: Option<&mut OnCreate>,
        statement: FailedStatement,
    ) {
        self.failures
            .lock()
            .push((error.to_string(), statement, on_create.is_some()));
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // The members, read before the team goes, for onDeleteSuccess.
        let mut members = FindBy::new(Map::new(), InteractionProps::root());
        if let Some(team) = delete_by.query.get("_id") {
            members.query.insert("teamId".to_string(), team.clone());
        }
        let found = ctx.service.find_with(table("TeamMember")?, members).await?;
        let ids: Vec<Value> = found
            .rows
            .iter()
            .filter_map(|member| member.get("_id").cloned())
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ids),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let ids = on_delete
            .carry_forward
            .take::<Vec<Value>>()
            .unwrap_or_default();
        let query = row(json!({"_id": {"_type": "Includes", "value": ids}}));
        ctx.service
            .delete_by(
                table("TeamMember")?,
                DeleteBy::new(query, InteractionProps::root()),
            )
            .await?;
        Ok(())
    }
}

/// A team member's hooks: as Node's TeamMemberService, they hold the person a membership names
/// to the project themselves - one who is not a member yet is who joins - so the check of the
/// records a create names leaves the user to them.
struct TeamMemberHooks;

#[async_trait]
impl ModelHooks for TeamMemberHooks {
    fn relations_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        vec!["user"]
    }
}

#[tokio::test]
async fn hooks_write_other_tables_through_the_service_and_hear_of_refused_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let hooks = Arc::new(TeamHooks::default());
    let mut registry = PgHookRegistry::new();
    registry.register("Team", hooks.clone())?;
    registry.register("TeamMember", Arc::new(TeamMemberHooks))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let teams = table("Team")?;

    // The team as onBeforeCreate left it, and its creator a member of it.
    let created = service
        .create(teams, row(json!({"name": "SRE"})), &project_owner(), vec![])
        .await?;
    let team = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    let (description,): (Option<String>,) =
        sqlx::query_as("SELECT description FROM \"Team\" WHERE _id = $1")
            .bind(team)
            .fetch_one(&pool)
            .await?;
    assert_eq!(description.as_deref(), Some("The SRE team"));
    let members: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT \"userId\", \"hasAcceptedInvitation\" FROM \"TeamMember\" WHERE \"teamId\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(team)
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, vec![(Uuid::parse_str(OWNER)?, true)]);

    // Its members leave with it.
    assert_eq!(
        service
            .delete_one_by_id(teams, team, false, &project_owner())
            .await?,
        1
    );
    let (left,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"TeamMember\" WHERE \"teamId\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(team)
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);

    // A write PostgreSQL refuses: onCreateError hears it was the INSERT, in its own
    // transaction, with the create onBeforeCreate left.
    let refused = service
        .create(
            teams,
            row(json!({"name": "Ghost", "projectId": NO_PROJECT})),
            &InteractionProps::root(),
            vec![],
        )
        .await;
    assert!(refused.is_err());
    let failures = hooks.failures.lock().clone();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].1, FailedStatement::write(true));
    assert_eq!(failures[0].1.failed_step, WriteStep::Write);
    assert!(failures[0].2);
    Ok(())
}

const POLICY_LOG: &str = "55555555-5555-4555-8555-555555555555";
const POLICY_LOG_TIMELINE: &str = "66666666-6666-4666-8666-666666666666";
const USER_LOG: &str = "77777777-7777-4777-8777-777777777777";
const NOTIFICATION: &str = "88888888-8888-4888-8888-888888888888";
const OTHER_NOTIFICATION: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const THIRD_NOTIFICATION: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

/// A page's notifications to its person, each `Sending` at version 1, as a page writes them
/// before it sends them - and the page, its run and the person's log they belong to.
/// A team's hooks that have its first member written with it.
struct WithFirstMember(&'static str);

#[async_trait]
impl ModelHooks for WithFirstMember {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let member = json!({
            "teamId": on_create.create_by.data.get("_id"),
            "projectId": PROJECT,
            "userId": self.0,
            "hasAcceptedInvitation": true,
        });
        on_create.rows.push(RowWithRecord {
            table: table("TeamMember")?,
            data: row(member),
        });
        Ok(())
    }
}

/// Neither is there without the other, whatever becomes of the server.
#[tokio::test]
async fn a_row_that_goes_with_a_record_is_written_with_it_or_neither_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    // Nobody has the id of the project.
    for (person, are_there) in [(OWNER, 1), (PROJECT, 0)] {
        let mut hooks = PgHookRegistry::new();
        hooks.register("Team", Arc::new(WithFirstMember(person)))?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let team = row(json!({ "projectId": PROJECT, "name": format!("Team of {person}") }));
        let created = service
            .create_with(table("Team")?, CreateBy::new(team, project_owner()))
            .await;
        assert_eq!(created.is_ok(), are_there == 1, "{created:?}");
        let written: (i64, i64) = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "Team" WHERE "name" = $1),
                      (SELECT COUNT(*) FROM "TeamMember" m JOIN "Team" t ON t."_id" = m."teamId"
                       WHERE t."name" = $1 AND m."userId"::text = $2)"#,
        )
        .bind(format!("Team of {person}"))
        .bind(person)
        .fetch_one(&pool)
        .await?;
        assert_eq!(written, (are_there, are_there), "{person}");
    }
    Ok(())
}

async fn seed_notifications(pool: &PgPool) -> Result<(), sqlx::Error> {
    let event = "'Incident Created'";
    let mut statements = vec![
        format!("INSERT INTO \"OnCallDutyPolicyExecutionLog\" (_id, version, \"projectId\", status, \"statusMessage\", \"userNotificationEventType\") VALUES ('{POLICY_LOG}', 1, '{PROJECT}', 'Executing', 'Paging', {event})"),
        format!("INSERT INTO \"OnCallDutyPolicyExecutionLogTimeline\" (_id, version, \"projectId\", \"onCallDutyPolicyExecutionLogId\", status, \"statusMessage\", \"userNotificationEventType\") VALUES ('{POLICY_LOG_TIMELINE}', 1, '{PROJECT}', '{POLICY_LOG}', 'Started', 'Paging', {event})"),
        format!("INSERT INTO \"UserOnCallLog\" (_id, version, \"projectId\", \"onCallDutyPolicyExecutionLogId\", \"onCallDutyPolicyExecutionLogTimelineId\", \"userId\", status, \"statusMessage\", \"userNotificationEventType\") VALUES ('{USER_LOG}', 1, '{PROJECT}', '{POLICY_LOG}', '{POLICY_LOG_TIMELINE}', '{OWNER}', 'Executing', 'Paging', {event})"),
    ];
    for notification in [NOTIFICATION, OTHER_NOTIFICATION, THIRD_NOTIFICATION] {
        statements.push(format!("INSERT INTO \"UserOnCallLogTimeline\" (_id, version, \"projectId\", \"onCallDutyPolicyExecutionLogId\", \"onCallDutyPolicyExecutionLogTimelineId\", \"userId\", \"userNotificationLogId\", status, \"statusMessage\", \"userNotificationEventType\") VALUES ('{notification}', 1, '{PROJECT}', '{POLICY_LOG}', '{POLICY_LOG_TIMELINE}', '{OWNER}', '{USER_LOG}', 'Sending', 'Sending the notification', {event})"));
    }
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A notification as its row holds it: its status, its message and its version.
async fn notification(pool: &PgPool, id: &str) -> Result<(String, String, i32), sqlx::Error> {
    sqlx::query_as(
        "SELECT status, \"statusMessage\", version FROM \"UserOnCallLogTimeline\" WHERE _id = $1::uuid",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// A notification's hooks, as the update of one row runs them: the queries `on_before_update`
/// was handed, and the rows each `on_update_success` was told were written. A write held in
/// `meanwhile` lands between the hooks and the row's `UPDATE`, as another writer's would.
#[derive(Default)]
struct NotificationHooks {
    queries: Mutex<Vec<Map<String, Value>>>,
    written: Mutex<Vec<Vec<Uuid>>>,
    meanwhile: Mutex<Option<(PgPool, String)>>,
}

#[async_trait]
impl ModelHooks for NotificationHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.queries.lock().push(update_by.query.clone());
        let meanwhile = self.meanwhile.lock().take();
        if let Some((pool, sql)) = meanwhile {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.written.lock().push(updated_ids.to_vec());
        Ok(())
    }
}

/// Node's `updateOneBy`, as `UserOnCallLogTimeline:SettleStuckNotifications` writes a
/// notification it read: at the status and version it read, with the table's hooks.
#[tokio::test]
async fn a_conditional_update_writes_its_row_only_while_the_row_holds_what_it_names() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_notifications(&pool).await?;
    let hooks = Arc::new(NotificationHooks::default());
    let mut registry = PgHookRegistry::new();
    registry.register("UserOnCallLogTimeline", hooks.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let notifications = table("UserOnCallLogTimeline")?;
    let root = InteractionProps::root();
    let at = |status: &str, version: i32| {
        row(json!({"_id": NOTIFICATION, "status": status, "version": version}))
    };
    let settled = || row(json!({"status": "Error", "statusMessage": "No result came"}));
    let written = || hooks.written.lock().clone();
    let notification_id = Uuid::parse_str(NOTIFICATION)?;

    // A write that matches: the row, at the status and version read, is written and moves
    // on; its hooks are handed the query as sent, and told of the row.
    let count = service
        .update_one_by(notifications, at("Sending", 1), settled(), &root)
        .await?;
    assert_eq!(count, 1);
    let expected = ("Error".to_string(), "No result came".to_string(), 2);
    assert_eq!(notification(&pool, NOTIFICATION).await?, expected);
    assert_eq!(hooks.queries.lock().clone(), vec![at("Sending", 1)]);
    assert_eq!(written(), vec![vec![notification_id]]);

    // One that does not - the row says Error now: no row is written, and the update's success
    // is handed none.
    let sent = || row(json!({"status": "Sent", "statusMessage": "Sent late"}));
    let count = service
        .update_one_by(notifications, at("Sending", 2), sent(), &root)
        .await?;
    assert_eq!(count, 0);
    assert_eq!(notification(&pool, NOTIFICATION).await?, expected);
    assert_eq!(written(), vec![vec![notification_id], vec![]]);

    // The version guard: at a version the row has moved past, nothing is written.
    let count = service
        .update_one_by(notifications, at("Error", 1), sent(), &root)
        .await?;
    assert_eq!(count, 0);
    assert_eq!(notification(&pool, NOTIFICATION).await?, expected);

    // Nor when a write lands between the read and the row's UPDATE: the UPDATE asks again,
    // and the write that landed stays.
    *hooks.meanwhile.lock() = Some((
        pool.clone(),
        format!("UPDATE \"UserOnCallLogTimeline\" SET version = version + 1, \"statusMessage\" = 'Reported' WHERE _id = '{NOTIFICATION}'"),
    ));
    let count = service
        .update_one_by(notifications, at("Error", 2), sent(), &root)
        .await?;
    assert_eq!(count, 0);
    let reported = ("Error".to_string(), "Reported".to_string(), 3);
    assert_eq!(notification(&pool, NOTIFICATION).await?, reported);

    // At the version it holds now, it is written.
    let count = service
        .update_one_by(notifications, at("Error", 3), sent(), &root)
        .await?;
    assert_eq!(count, 1);
    let late = ("Sent".to_string(), "Sent late".to_string(), 4);
    assert_eq!(notification(&pool, NOTIFICATION).await?, late);

    // A deleted row is no row to write, whatever it holds.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE \"UserOnCallLogTimeline\" SET \"deletedAt\" = now() WHERE _id = '{NOTIFICATION}'"
    )))
    .execute(&pool)
    .await?;
    let count = service
        .update_one_by(notifications, at("Sent", 4), settled(), &root)
        .await?;
    assert_eq!(count, 0);
    assert_eq!(notification(&pool, NOTIFICATION).await?, late);
    let tail = written().split_off(2);
    assert_eq!(tail, vec![vec![], vec![], vec![notification_id], vec![]]);

    // A query that names several rows writes one of them only.
    let sending = row(json!({"status": "Sending"}));
    let count = service
        .update_one_by(notifications, sending, settled(), &root)
        .await?;
    assert_eq!(count, 1);
    let (still_sending,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"UserOnCallLogTimeline\" WHERE status = 'Sending' AND \"deletedAt\" IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_sending, 1);
    let last = written().pop().unwrap_or_default();
    assert_eq!(last.len(), 1);
    assert!([OTHER_NOTIFICATION, THIRD_NOTIFICATION].contains(&last[0].to_string().as_str()));
    Ok(())
}

/// A label's hooks that read, as a delete's hook does, the rows the delete takes, and say which
/// they read.
#[derive(Default)]
struct LabelsReadOnDelete {
    read: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl ModelHooks for LabelsReadOnDelete {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("name".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        self.read.lock().extend(
            rows.iter()
                .filter_map(|row| row.get("_id").and_then(Value::as_str))
                .filter_map(|id| Uuid::parse_str(id).ok()),
        );
        Ok(OnDelete::new(delete_by))
    }
}

/// Node's `hardDeleteBy` read and deleted the rows soft deleted before too - the daily purge of
/// rows soft deleted long ago depends on it - and a hook's read of the rows it deletes read them
/// as well; a plain delete never finds them.
#[tokio::test]
async fn a_delete_for_good_finds_the_rows_deleted_before_and_so_do_its_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let insert = |name: &'static str, deleted_days_ago: Option<i32>| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "Label" (version, "projectId", name, slug, color, "deletedAt")
                   VALUES (1, $1, $2, $2, '#000000',
                           CASE WHEN $3::int IS NULL THEN NULL ELSE now() - make_interval(days => $3::int) END)
                   RETURNING _id"#,
            )
            .bind(Uuid::parse_str(PROJECT).unwrap_or_default())
            .bind(name)
            .bind(deleted_days_ago)
            .fetch_one(&pool)
            .await
        }
    };
    let long_deleted = insert("long-deleted", Some(40)).await?;
    let lately_deleted = insert("lately-deleted", Some(2)).await?;
    let live = insert("live", None).await?;

    let hooks = Arc::new(LabelsReadOnDelete::default());
    let mut registry = PgHookRegistry::new();
    registry.register("Label", hooks.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let labels = table("Label")?;
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339();
    let due = || row(json!({"deletedAt": {"_type": "LessThan", "value": cutoff}}));
    let names = |pool: PgPool| async move {
        sqlx::query_scalar::<_, Uuid>(r#"SELECT _id FROM "Label" ORDER BY name"#)
            .fetch_all(&pool)
            .await
    };

    // A plain delete reads live rows only: the rows deleted before are none of its business.
    let mut plain = DeleteBy::new(due(), InteractionProps::root());
    plain.limit = 1000;
    assert_eq!(service.delete_by(labels, plain).await?, 0);
    assert!(hooks.read.lock().is_empty());
    assert_eq!(names(pool.clone()).await?.len(), 3);

    // A delete for good finds the row deleted over 30 days ago, hands it to the hook's read,
    // and takes it; the row deleted lately and the live one stay.
    let mut for_good = DeleteBy::new(due(), InteractionProps::root());
    for_good.limit = 1000;
    assert_eq!(service.hard_delete_by(labels, for_good).await?, 1);
    assert_eq!(hooks.read.lock().clone(), vec![long_deleted]);
    let mut left = names(pool.clone()).await?;
    left.sort();
    let mut expected = vec![lately_deleted, live];
    expected.sort();
    assert_eq!(left, expected);
    Ok(())
}

/// Holds every label while one is deleted, and counts them before and after - where it does not
/// refuse the delete after.
#[derive(Debug, Default)]
struct LabelsCounted {
    refuses: bool,
    counts: Mutex<Vec<i64>>,
}

impl LabelsCounted {
    async fn count(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let count = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Label""#)
            .fetch_one(connection)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        self.counts.lock().push(count);
        Ok(())
    }
}

#[async_trait]
impl ReadsWithDelete for LabelsCounted {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        sqlx::query(r#"SELECT 1 FROM "Label" FOR UPDATE"#)
            .execute(&mut *connection)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        self.count(connection).await
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        if self.refuses {
            return Err(DbError::BadData("One label is too few.".to_string()));
        }
        self.count(connection).await
    }
}

/// What a delete finds out about other rows, it reads in its own transaction: before its row goes,
/// and once it is gone. A refusal then is the delete's answer, keeps the row, and leaves nothing
/// locked.
#[tokio::test]
async fn a_delete_reads_other_rows_in_its_own_transaction() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let made: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color)
           SELECT 1, $1, name, name, '#000000' FROM UNNEST(ARRAY['one', 'two']) AS name
           RETURNING _id"#,
    )
    .bind(Uuid::parse_str(PROJECT)?)
    .fetch_all(&pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let delete = |labels: &Arc<LabelsCounted>| {
        let mut delete = DeleteBy::by_id(made[0], InteractionProps::root());
        delete.reads.push(labels.clone());
        delete
    };

    let refusing = Arc::new(LabelsCounted {
        refuses: true,
        ..LabelsCounted::default()
    });
    let refused = service.delete_by(table("Label")?, delete(&refusing)).await;
    let too_few = DbError::BadData("One label is too few.".to_string());
    assert_eq!(refused, Err(too_few));
    let free = sqlx::query(r#"SELECT 1 FROM "Label" FOR UPDATE"#).fetch_all(&pool);
    let free = tokio::time::timeout(Duration::from_secs(20), free).await??;
    assert_eq!(free.len(), 2);

    let counted = Arc::new(LabelsCounted::default());
    let deleted = service.delete_by(table("Label")?, delete(&counted)).await?;
    assert_eq!(deleted, 1);
    assert_eq!(*counted.counts.lock(), [2, 1]);
    Ok(())
}

/// What a move of a rule writes with it: the project is named after the rule and its places. The
/// first rule stays where it is.
#[derive(Debug)]
struct MoveNamesProject;

#[async_trait]
impl WritesWithRecord for MoveNamesProject {
    fn columns(&self) -> &'static [&'static str] {
        &["name", "order"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let name = after.get("name").and_then(Value::as_str).unwrap_or("?");
        let (from, to) = (json!(before.get("order")), json!(after.get("order")));
        sqlx::query(r#"UPDATE "Project" SET name = $2 WHERE _id = $1::uuid"#)
            .bind(PROJECT)
            .bind(format!("{name} from {from} to {to}"))
            .execute(connection)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        if from == json!(1) {
            return Err(DbError::BadData("the first rule stays".to_string()));
        }
        Ok(())
    }
}

struct RuleHooks;

#[async_trait]
impl ModelHooks for RuleHooks {
    fn writes_with_move(&self) -> Vec<Arc<dyn WritesWithRecord>> {
        vec![Arc::new(MoveNamesProject)]
    }
}

/// It is told of the row moved, as it was and as it is, and nothing is moved without it.
#[tokio::test]
async fn what_goes_with_a_move_is_written_with_it_or_nothing_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let rules = table("IncidentReminderRule")?;
    let mut hooks = PgHookRegistry::new();
    hooks.register("IncidentReminderRule", Arc::new(RuleHooks))?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    let mut ids = Vec::new();
    for (order, name) in (1..).zip(["A", "B", "C"]) {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentReminderRule"
                   (version, "projectId", name, "order", "reminderIntervalInMinutes")
               VALUES (1, $1::uuid, $2, $3, 60) RETURNING _id"#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(order)
        .fetch_one(&pool)
        .await?;
        ids.push(id);
    }
    let stands = async || -> Result<(Vec<String>, String), sqlx::Error> {
        let rules = r#"SELECT name FROM "IncidentReminderRule" ORDER BY "order""#;
        let project = r#"SELECT name FROM "Project""#;
        Ok((
            sqlx::query_scalar(rules).fetch_all(&pool).await?,
            sqlx::query_scalar(project).fetch_one(&pool).await?,
        ))
    };

    let root = InteractionProps::root();
    service.move_in_list(rules, ids[2], ids[0], &root).await?;
    let moved = (
        ["C", "A", "B"].map(String::from).to_vec(),
        "C from 3 to 1".to_string(),
    );
    assert_eq!(stands().await?, moved);

    let refused = service.move_in_list(rules, ids[2], ids[1], &root).await;
    assert_eq!(
        refused.err(),
        Some(DbError::BadData("the first rule stays".to_string()))
    );
    assert_eq!(stands().await?, moved);
    Ok(())
}
