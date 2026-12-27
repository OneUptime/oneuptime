//! The guards a state's or value's hooks run (`state_order_guard`, `archivable_value_guard`),
//! over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without
//! it unless `OU_TEST_REQUIRE_SERVICES=1`), with the refusals Node's `StateOrderGuard` and
//! `ArchivableValueGuard` tests expect.

use ou_db_pg::list_order::ListOrderChange;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, MovedRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::state_order_guard::{self, Placement};
use ou_model_hooks::{archivable_value_guard, archivable_values, state_order};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// A project whose states were saved out of order, before the rule.
const OLD_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
/// A project with no states yet.
const EMPTY_PROJECT: &str = "33333333-3333-4333-8333-333333333333";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";

const SCHEDULED: &str = "a1000000-0000-4000-8000-000000000001";
const ONGOING: &str = "a1000000-0000-4000-8000-000000000002";
const ENDED: &str = "a1000000-0000-4000-8000-000000000003";
const COMPLETED: &str = "a1000000-0000-4000-8000-000000000004";
/// One the project added, archived.
const VERIFYING: &str = "a1000000-0000-4000-8000-000000000005";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The project's owner, signed in to it.
fn owner() -> InteractionProps {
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

fn owner_of(project: &str) -> InteractionProps {
    let mut props = owner();
    props.tenant_id = Some(project.to_string());
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A database holding three projects: the first with Node's four built-in maintenance states
/// and an archived "Verifying" between them, the second with its states out of order. And a `PgService`
/// over it that runs no hooks: the guards are called as a table's hooks call them.
async fn seeded(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    for (project, slug) in [
        (PROJECT, "acme"),
        (OLD_PROJECT, "old"),
        (EMPTY_PROJECT, "new"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(project)
        .bind(slug)
        .execute(pool)
        .await?;
    }
    let states = [
        (
            SCHEDULED,
            PROJECT,
            "Scheduled",
            1,
            "isScheduledState",
            false,
        ),
        (ONGOING, PROJECT, "Ongoing", 2, "isOngoingState", false),
        (VERIFYING, PROJECT, "Verifying", 3, "", true),
        (ENDED, PROJECT, "Ended", 4, "isEndedState", false),
        (COMPLETED, PROJECT, "Completed", 5, "isResolvedState", false),
    ];
    for (at, (id, project, name, order, flag, archived)) in states.into_iter().enumerate() {
        let flag_column = if flag.is_empty() {
            "isOngoingState"
        } else {
            flag
        };
        let statement = format!(
            r#"INSERT INTO "ScheduledMaintenanceState" (_id, version, "projectId", name, slug, color, "order", "{flag_column}", "isArchived", "createdAt")
               VALUES ($1::uuid, 1, $2::uuid, $3, $3, '#000000', $4, $5, $6, now() - make_interval(mins => $7))"#
        );
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(order)
            .bind(!flag.is_empty())
            .bind(archived)
            .bind(60 - i32::try_from(at)?)
            .execute(pool)
            .await?;
    }
    // Saved before the rule: the completed state above the scheduled one.
    for (name, order, flag) in [
        ("Done", 1, "isResolvedState"),
        ("Planned", 2, "isScheduledState"),
    ] {
        let statement = format!(
            r#"INSERT INTO "ScheduledMaintenanceState" (version, "projectId", name, slug, color, "order", "{flag}")
               VALUES (1, $1::uuid, $2, $2, '#000000', $3, true)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(OLD_PROJECT)
            .bind(name)
            .bind(order)
            .execute(pool)
            .await?;
    }
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn states(service: &PgService) -> Result<HookContext<'_>, String> {
    Ok(HookContext {
        service,
        table: table("ScheduledMaintenanceState")?,
    })
}

/// Each of the project's states by name, at its place.
async fn places(pool: &PgPool, project: &str) -> Result<Vec<(String, i16)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT name, "order" FROM "ScheduledMaintenanceState" WHERE "projectId" = $1::uuid ORDER BY "order", "createdAt""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

/// Takes a state's mark off as no caller can, for what a list without one of its kind is held to.
async fn take_mark_off(pool: &PgPool, id: &str, flag: &str) -> Result<(), sqlx::Error> {
    let statement =
        format!(r#"UPDATE "ScheduledMaintenanceState" SET "{flag}" = false WHERE _id = $1::uuid"#);
    sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_new_maintenance_state_takes_the_completed_state_s_place() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;

    // Created without a place: it goes just above the completed state, which steps down.
    let mut create_by = CreateBy::new(
        object(json!({"name": "Verifying", "projectId": PROJECT})),
        owner(),
    );
    let placement = state_order_guard::before_create(ctx, definition, &mut create_by).await?;
    assert_eq!(create_by.data.get("order"), Some(&json!(5)));
    let expected = Placement {
        column: "order",
        sibling_changes: vec![ListOrderChange {
            id: COMPLETED.to_string(),
            value: 6.0,
        }],
    };
    assert_eq!(placement.as_ref(), Some(&expected));
    state_order_guard::make_room(Some(&pool), "ScheduledMaintenanceState", &expected).await;
    assert_eq!(
        places(&pool, PROJECT).await?,
        [
            ("Scheduled".to_string(), 1),
            ("Ongoing".to_string(), 2),
            ("Verifying".to_string(), 3),
            ("Ended".to_string(), 4),
            ("Completed".to_string(), 6),
        ]
    );

    // A built-in placed by the server keeps the order: the rows step aside for it first.
    take_mark_off(&pool, ENDED, "isEndedState").await?;
    let mut ended = CreateBy::new(
        object(json!({"name": "Over", "projectId": PROJECT, "isEndedState": true})),
        owner(),
    );
    let placed = state_order_guard::before_create(ctx, definition, &mut ended).await?;
    assert_eq!(ended.data.get("order"), Some(&json!(6)));
    assert_eq!(
        placed.map(|placement| placement.sibling_changes),
        Some(vec![ListOrderChange {
            id: COMPLETED.to_string(),
            value: 7.0,
        }])
    );

    // With no completed state, the row is left as it is: the list puts it last.
    let mut first = CreateBy::new(
        object(json!({"name": "Scheduled", "projectId": EMPTY_PROJECT})),
        owner_of(EMPTY_PROJECT),
    );
    assert_eq!(
        state_order_guard::before_create(ctx, definition, &mut first).await?,
        None
    );
    assert_eq!(first.data.get("order"), None);

    // A place the caller wrote is theirs, and a root create of one costs no read.
    let mut written = CreateBy::new(
        object(json!({"name": "Late", "projectId": PROJECT, "order": 2, "isResolvedState": true})),
        InteractionProps::root(),
    );
    assert_eq!(
        state_order_guard::before_create(ctx, definition, &mut written).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_create_that_breaks_the_path_or_names_no_project_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;

    // A second completed state is refused wherever it goes, also where the server puts it.
    for order in [json!(9), Value::Null] {
        let mut second = CreateBy::new(
            object(json!({
                "name": "Closed",
                "projectId": PROJECT,
                "order": order,
                "isResolvedState": true
            })),
            owner(),
        );
        assert_eq!(
            refusal(state_order_guard::before_create(ctx, definition, &mut second).await),
            "\"Completed\" is the completed state of this project, and a project has only one. Rename that one instead of adding another."
        );
    }

    // What a project without one is held to.
    take_mark_off(&pool, COMPLETED, "isResolvedState").await?;
    let mut on_top = CreateBy::new(
        object(json!({"name": "Done", "projectId": PROJECT, "order": 1, "isResolvedState": true})),
        owner(),
    );
    assert_eq!(
        refusal(state_order_guard::before_create(ctx, definition, &mut on_top).await),
        "Maintenance events only ever move down this list, so the completed state (\"Done\") has to stay below the scheduled state (\"Scheduled\")."
    );
    // A create that names its own id is read by it.
    let mut with_id = CreateBy::new(
        object(json!({
            "_id": "a1000000-0000-4000-8000-000000000099",
            "name": "Done",
            "projectId": PROJECT,
            "order": 1,
            "isResolvedState": true
        })),
        owner(),
    );
    assert_eq!(
        refusal(state_order_guard::before_create(ctx, definition, &mut with_id).await),
        "Maintenance events only ever move down this list, so the completed state (\"Done\") has to stay below the scheduled state (\"Scheduled\")."
    );
    let mut where_it_belongs = CreateBy::new(
        object(
            json!({"name": "Closed", "projectId": PROJECT, "order": 9, "isResolvedState": true}),
        ),
        owner(),
    );
    assert_eq!(
        state_order_guard::before_create(ctx, definition, &mut where_it_belongs).await?,
        None
    );
    let mut nowhere = CreateBy::new(object(json!({"name": "Verifying"})), owner());
    assert_eq!(
        refusal(state_order_guard::before_create(ctx, definition, &mut nowhere).await),
        "Scheduled Maintenance State projectId is required"
    );
    Ok(())
}

#[tokio::test]
async fn making_room_never_fails_the_create() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seeded(&pool).await?;
    ou_testkit::trace_everything();
    let placement = Placement {
        column: "order",
        sibling_changes: vec![ListOrderChange {
            id: COMPLETED.to_string(),
            value: 7.0,
        }],
    };
    // No database, a table that is not there, and nothing to move: nothing is written.
    state_order_guard::make_room(None, "ScheduledMaintenanceState", &placement).await;
    state_order_guard::make_room(Some(&pool), "NoSuchTable", &placement).await;
    let nothing = Placement {
        column: "order",
        sibling_changes: Vec::new(),
    };
    state_order_guard::make_room(Some(&pool), "ScheduledMaintenanceState", &nothing).await;
    assert_eq!(
        places(&pool, PROJECT).await?[4],
        ("Completed".to_string(), 5)
    );
    Ok(())
}

#[tokio::test]
async fn an_update_that_breaks_the_path_is_refused_with_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;
    let update = |id: &str, data: Value| -> Result<UpdateBy, uuid::Error> {
        Ok(UpdateBy::by_id(Uuid::parse_str(id)?, object(data), owner()))
    };

    let mut to_the_top = update(COMPLETED, json!({"order": 1}))?;
    assert_eq!(
        refusal(state_order_guard::before_update(ctx, definition, &mut to_the_top).await),
        "Maintenance events only ever move down this list, so the completed state (\"Completed\") has to stay below the scheduled state (\"Scheduled\")."
    );
    let mut cleared = update(SCHEDULED, json!({"order": null}))?;
    assert!(
        refusal(state_order_guard::before_update(ctx, definition, &mut cleared).await)
            .starts_with("Maintenance events only ever move down this list")
    );

    // A move that keeps the order; an edit of nothing the rule reads; OneUptime's own write;
    // a list with no path to keep.
    let mut kept = update(ENDED, json!({"order": "4.5"}))?;
    state_order_guard::before_update(ctx, definition, &mut kept).await?;
    let mut renamed = update(COMPLETED, json!({"name": "Closed", "order": 1}))?;
    renamed.props = InteractionProps::root();
    state_order_guard::before_update(ctx, definition, &mut renamed).await?;
    let mut name_only = update(COMPLETED, json!({"name": "Closed"}))?;
    state_order_guard::before_update(ctx, definition, &mut name_only).await?;
    let mut statuses = update(COMPLETED, json!({"order": 1}))?;
    state_order_guard::before_update(ctx, &state_order::MONITOR_STATUS, &mut statuses).await?;

    // A list already out of order can still be put right, one change at a time.
    let mut old = UpdateBy::new(
        object(json!({"name": "Planned"})),
        object(json!({"order": 3})),
        owner_of(OLD_PROJECT),
    );
    state_order_guard::before_update(ctx, definition, &mut old).await?;

    // Marking a row is held to the order too.
    take_mark_off(&pool, COMPLETED, "isResolvedState").await?;
    let mut made_resolved = update(ONGOING, json!({"isResolvedState": true}))?;
    assert_eq!(
        refusal(state_order_guard::before_update(ctx, definition, &mut made_resolved).await),
        "Maintenance events only ever move down this list, so the completed state (\"Ongoing\") has to stay below the ended state (\"Ended\")."
    );
    Ok(())
}

#[tokio::test]
async fn an_update_leaves_one_state_of_each_built_in_kind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;
    let one = |id: &str| json!({"_id": id});
    let every_state = json!({"projectId": PROJECT});

    let last = "\"Ended\" is the ended state of this project, and maintenance events need one. It can be renamed, but it stays the ended state.";
    let second = "\"Ended\" is the ended state of this project, and a project has only one. Rename that one instead of adding another.";
    for (written, is_ended, refused) in [
        (one(ENDED), json!(false), Some(last)),
        (one(ENDED), Value::Null, Some(last)),
        (every_state.clone(), json!(false), Some(last)),
        (one(COMPLETED), json!(true), Some(second)),
        (every_state, json!(true), Some(second)),
        // What they have already.
        (one(ENDED), json!(true), None),
        (one(COMPLETED), json!(false), None),
    ] {
        let answered = refused.map_or(Ok(()), |why| Err(DbError::BadData(why.to_string())));
        for (props, answered) in [(owner(), answered), (InteractionProps::root(), Ok(()))] {
            let data = object(json!({"isEndedState": is_ended}));
            let mut update_by = UpdateBy::new(object(written.clone()), data, props);
            assert_eq!(
                state_order_guard::before_update(ctx, definition, &mut update_by).await,
                answered,
                "{written} {is_ended}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_move_that_breaks_the_path_is_refused_with_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;
    let moved = |rows: &[(&str, i64)]| -> Vec<MovedRow> {
        rows.iter()
            .map(|(id, order)| MovedRow {
                id: id.to_uppercase(),
                order: *order,
            })
            .collect()
    };

    let to_the_top = moved(&[(COMPLETED, 1), (SCHEDULED, 2), (ONGOING, 3), (ENDED, 4)]);
    assert_eq!(
        refusal(state_order_guard::before_move(ctx, definition, &to_the_top, &owner()).await),
        "Maintenance events only ever move down this list, so the completed state (\"Completed\") has to stay below the scheduled state (\"Scheduled\")."
    );
    let mut nowhere = owner();
    nowhere.tenant_id = None;
    assert_eq!(
        refusal(state_order_guard::before_move(ctx, definition, &to_the_top, &nowhere).await),
        "Project ID is required."
    );
    // A move that keeps the order, OneUptime's own, an empty one, a list with no path.
    let kept = moved(&[(ENDED, 3), (VERIFYING, 4)]);
    state_order_guard::before_move(ctx, definition, &kept, &owner()).await?;
    let root = InteractionProps::root();
    state_order_guard::before_move(ctx, definition, &to_the_top, &root).await?;
    state_order_guard::before_move(ctx, definition, &[], &owner()).await?;
    state_order_guard::before_move(ctx, &state_order::MONITOR_STATUS, &to_the_top, &owner())
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_last_state_of_a_built_in_kind_is_never_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &state_order::SCHEDULED_MAINTENANCE_STATE;
    let delete = |id: &str, props: InteractionProps| -> Result<DeleteBy, uuid::Error> {
        Ok(DeleteBy::by_id(Uuid::parse_str(id)?, props))
    };

    let mut completed = delete(COMPLETED, owner())?;
    assert_eq!(
        refusal(state_order_guard::before_delete(ctx, definition, &mut completed).await),
        "\"Completed\" is the completed state of this project, and maintenance events need one. It can be renamed, but not deleted."
    );
    let mut added = delete(VERIFYING, owner())?;
    state_order_guard::before_delete(ctx, definition, &mut added).await?;
    let mut by_root = delete(COMPLETED, InteractionProps::root())?;
    state_order_guard::before_delete(ctx, definition, &mut by_root).await?;
    let mut severity = delete(COMPLETED, owner())?;
    state_order_guard::before_delete(ctx, &state_order::INCIDENT_SEVERITY, &mut severity).await?;
    Ok(())
}

#[tokio::test]
async fn a_name_an_archived_state_has_is_answered_with_where_to_unarchive_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &archivable_values::SCHEDULED_MAINTENANCE_STATE;

    let named = |name: &str, props: InteractionProps| {
        CreateBy::new(object(json!({"name": name, "projectId": PROJECT})), props)
    };
    match archivable_value_guard::before_create(ctx, definition, &named("  verifying ", owner()))
        .await
    {
        Err(DbError::NameTaken { message, .. }) => assert_eq!(
            message,
            "An archived scheduled maintenance state is already called \"verifying\". Unarchive it in Scheduled Maintenance > Settings > Maintenance State, or choose another name."
        ),
        other => return Err(format!("not refused: {other:?}").into()),
    }
    // A name only like it - its wildcards are its own characters - and a new one.
    archivable_value_guard::before_create(ctx, definition, &named("Ver*", owner())).await?;
    archivable_value_guard::before_create(ctx, definition, &named("V_rifying", owner())).await?;
    archivable_value_guard::before_create(ctx, definition, &named("Checking", owner())).await?;
    // No name to compare: a blank one, or one that is not text.
    archivable_value_guard::before_create(ctx, definition, &named("  ", owner())).await?;
    let unnamed = CreateBy::new(object(json!({"name": 5, "projectId": PROJECT})), owner());
    archivable_value_guard::before_create(ctx, definition, &unnamed).await?;
    // OneUptime's own create, a create in no project, and one whose project is in its data.
    archivable_value_guard::before_create(
        ctx,
        definition,
        &named("Verifying", InteractionProps::root()),
    )
    .await?;
    let mut nowhere = owner();
    nowhere.tenant_id = None;
    let no_project = CreateBy::new(object(json!({"name": "Verifying"})), nowhere.clone());
    archivable_value_guard::before_create(ctx, definition, &no_project).await?;
    assert!(matches!(
        archivable_value_guard::before_create(ctx, definition, &named("Verifying", nowhere)).await,
        Err(DbError::NameTaken { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn a_value_created_archived_is_held_to_the_archive_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &archivable_values::SCHEDULED_MAINTENANCE_STATE;

    let built_in = CreateBy::new(
        object(
            json!({"name": " Start ", "projectId": PROJECT, "isArchived": true, "isScheduledState": true}),
        ),
        owner(),
    );
    assert_eq!(
        refusal(archivable_value_guard::before_create(ctx, definition, &built_in).await),
        "\"Start\": New maintenance events start in this state, so it can't be archived."
    );
    let custom = CreateBy::new(
        object(json!({"name": "Old", "projectId": PROJECT, "isArchived": true})),
        owner(),
    );
    archivable_value_guard::before_create(ctx, definition, &custom).await?;

    // A project keeps one severity that is not archived.
    let severities = HookContext {
        service: &service,
        table: table("IncidentSeverity")?,
    };
    let severity = CreateBy::new(
        object(json!({"name": "Low", "projectId": PROJECT, "isArchived": true})),
        owner(),
    );
    assert_eq!(
        refusal(
            archivable_value_guard::before_create(
                severities,
                &archivable_values::INCIDENT_SEVERITY,
                &severity
            )
            .await
        ),
        "Every new incident needs a severity, so keep at least one that is not archived."
    );
    sqlx::query(r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order") VALUES (1, $1::uuid, 'High', 'high', '#000000', 1)"#)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    archivable_value_guard::before_create(
        severities,
        &archivable_values::INCIDENT_SEVERITY,
        &severity,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn archiving_a_built_in_or_protecting_an_archived_value_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let ctx = states(&service)?;
    let definition = &archivable_values::SCHEDULED_MAINTENANCE_STATE;
    let update = |id: &str, data: Value| -> Result<UpdateBy, uuid::Error> {
        Ok(UpdateBy::by_id(Uuid::parse_str(id)?, object(data), owner()))
    };

    let mut archive_ongoing = update(ONGOING, json!({"isArchived": true}))?;
    assert_eq!(
        refusal(archivable_value_guard::before_update(ctx, definition, &mut archive_ongoing).await),
        "\"Ongoing\": An event moves to this state when its maintenance starts, so it can't be archived."
    );
    let mut protect_archived = update(VERIFYING, json!({"isOngoingState": true}))?;
    assert_eq!(
        refusal(archivable_value_guard::before_update(ctx, definition, &mut protect_archived).await),
        "\"Verifying\" is archived. Unarchive it first: OneUptime moves records into this one, so it can't stay archived."
    );
    sqlx::query(r#"UPDATE "ScheduledMaintenanceState" SET name = '  ' WHERE _id = $1::uuid"#)
        .bind(VERIFYING)
        .execute(&pool)
        .await?;
    let mut protect_nameless = update(VERIFYING, json!({"isEndedState": true}))?;
    assert_eq!(
        refusal(archivable_value_guard::before_update(ctx, definition, &mut protect_nameless).await),
        "This scheduled maintenance state is archived. Unarchive it first: OneUptime moves records into this one, so it can't stay archived."
    );

    // Unarchived and protected at once; a live state protected; an archived one archived
    // again; a custom state archived; an edit of nothing the rule reads; OneUptime's own.
    for (id, data) in [
        (
            VERIFYING,
            json!({"isArchived": false, "isOngoingState": true}),
        ),
        (ENDED, json!({"isOngoingState": true})),
        (VERIFYING, json!({"isArchived": true})),
        (ENDED, json!({"name": "Over"})),
    ] {
        let mut allowed = update(id, data)?;
        archivable_value_guard::before_update(ctx, definition, &mut allowed).await?;
    }
    let mut by_root = update(ONGOING, json!({"isArchived": true}))?;
    by_root.props = InteractionProps::root();
    archivable_value_guard::before_update(ctx, definition, &mut by_root).await?;

    // The last live severity is never archived; one of two can be.
    let severities = HookContext {
        service: &service,
        table: table("IncidentSeverity")?,
    };
    let mut ids = Vec::new();
    for name in ["High", "Low"] {
        let id: (Uuid,) = sqlx::query_as(r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order") VALUES (1, $1::uuid, $2, $2, '#000000', 1) RETURNING _id"#)
            .bind(PROJECT)
            .bind(name)
            .fetch_one(&pool)
            .await?;
        ids.push(id.0.to_string());
    }
    let mut one_of_two = update(ids[0].as_str(), json!({"isArchived": true}))?;
    archivable_value_guard::before_update(
        severities,
        &archivable_values::INCIDENT_SEVERITY,
        &mut one_of_two,
    )
    .await?;
    let mut both = UpdateBy::new(
        object(json!({"projectId": PROJECT})),
        object(json!({"isArchived": true})),
        owner(),
    );
    assert_eq!(
        refusal(
            archivable_value_guard::before_update(
                severities,
                &archivable_values::INCIDENT_SEVERITY,
                &mut both
            )
            .await
        ),
        "Every new incident needs a severity, so keep at least one that is not archived."
    );
    Ok(())
}
