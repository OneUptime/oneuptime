//! Live PostgreSQL integration tests for the 5 state/archivable list tables registered by
//! `ou-model-hooks` (`MonitorStatus`, `ScheduledMaintenanceState`, `SecurityCaseStatus`,
//! `SecurityCasePriority`, and `Label`).

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, MovedRow, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
const USER: &str = "a2222222-2222-4222-8222-222222222222";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor: {name}"))
}

fn row(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

fn owner_props() -> InteractionProps {
    let mut props = InteractionProps::for_user(USER, Some(PROJECT));
    let mut tenants = HashMap::new();
    tenants.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = tenants;
    props
}

async fn setup_service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'StateListCo', 'statelistco')"
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{USER}', 1, 'Alice', 'alice@example.com', 'alice')"
    )))
    .execute(pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

async fn create_id(
    service: &PgService,
    tbl: &'static PgTableDescriptor,
    data: Value,
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    let created = service.create(tbl, row(data), props, vec![]).await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or_else(|| DbError::Database("missing _id".to_string()))?;
    Uuid::parse_str(id).map_err(|e| DbError::Database(e.to_string()))
}

#[tokio::test]
async fn monitor_status_placement_archivable_and_delete_guards() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let tbl = table("MonitorStatus")?;
    let root = InteractionProps::root();
    let owner = owner_props();

    // Seed Operational (priority 1) and Offline (priority 2)
    let op_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Operational",
            "color": "#00ff00",
            "priority": 1,
            "isOperationalState": true,
            "isOfflineState": false
        }),
        &root,
    )
    .await?;
    let offline_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Offline",
            "color": "#ff0000",
            "priority": 2,
            "isOperationalState": false,
            "isOfflineState": true
        }),
        &root,
    )
    .await?;

    // Creating a custom status without priority places it above Offline (priority 2)
    // and make_room moves Offline to priority 3.
    let degraded_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Degraded",
            "color": "#ffaa00",
            "isOperationalState": false,
            "isOfflineState": false
        }),
        &owner,
    )
    .await?;

    let (degraded_prio,): (i32,) =
        sqlx::query_as("SELECT priority FROM \"MonitorStatus\" WHERE _id = $1")
            .bind(degraded_id)
            .fetch_one(&pool)
            .await?;
    let (offline_prio,): (i32,) =
        sqlx::query_as("SELECT priority FROM \"MonitorStatus\" WHERE _id = $1")
            .bind(offline_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(degraded_prio, 2);
    assert_eq!(offline_prio, 3);

    // Archiving Operational built-in status is refused by archivable_value_guard
    let archive_err = service
        .update_by(
            tbl,
            UpdateBy::by_id(op_id, row(json!({ "isArchived": true })), owner.clone()),
        )
        .await;
    assert!(matches!(archive_err, Err(DbError::BadData(_))));

    // Deleting without _id is refused for non-root
    let no_id_delete = service
        .delete_by(
            tbl,
            DeleteBy::new(row(json!({ "projectId": PROJECT })), owner.clone()),
        )
        .await;
    assert!(matches!(
        no_id_delete,
        Err(DbError::BadData(msg)) if msg.contains("_id should be present")
    ));

    // Deleting the sole built-in Operational status is refused by state_order_guard
    let builtin_delete = service
        .delete_by(tbl, DeleteBy::by_id(op_id, owner.clone()))
        .await;
    assert!(matches!(builtin_delete, Err(DbError::BadData(_))));

    // Deleting the custom Degraded status succeeds
    let deleted = service
        .delete_by(tbl, DeleteBy::by_id(degraded_id, owner))
        .await?;
    assert_eq!(deleted, 1);

    Ok(())
}

#[tokio::test]
async fn scheduled_maintenance_state_order_move_and_delete_guards() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let tbl = table("ScheduledMaintenanceState")?;
    let root = InteractionProps::root();
    let owner = owner_props();

    let scheduled_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Scheduled",
            "color": "#111111",
            "order": 1,
            "isScheduledState": true
        }),
        &root,
    )
    .await?;
    let ongoing_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Ongoing",
            "color": "#222222",
            "order": 2,
            "isOngoingState": true
        }),
        &root,
    )
    .await?;
    let ended_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Ended",
            "color": "#333333",
            "order": 3,
            "isEndedState": true
        }),
        &root,
    )
    .await?;
    let resolved_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Completed",
            "color": "#444444",
            "order": 4,
            "isResolvedState": true
        }),
        &root,
    )
    .await?;

    // Placing custom state without order puts it above Completed (order 4) and bumps Completed to 5
    let custom_id = create_id(
        &service,
        tbl,
        json!({
            "projectId": PROJECT,
            "name": "Verifying",
            "color": "#555555"
        }),
        &owner,
    )
    .await?;
    let (custom_order,): (i16,) =
        sqlx::query_as("SELECT \"order\" FROM \"ScheduledMaintenanceState\" WHERE _id = $1")
            .bind(custom_id)
            .fetch_one(&pool)
            .await?;
    let (resolved_order,): (i16,) =
        sqlx::query_as("SELECT \"order\" FROM \"ScheduledMaintenanceState\" WHERE _id = $1")
            .bind(resolved_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(custom_order, 4);
    assert_eq!(resolved_order, 5);

    // Putting Scheduled after Ongoing via update is refused
    let bad_order = service
        .update_by(
            tbl,
            UpdateBy::by_id(scheduled_id, row(json!({ "order": 10 })), owner.clone()),
        )
        .await;
    assert!(matches!(bad_order, Err(DbError::BadData(_))));

    // Moving Ongoing before Scheduled via move_in_list is refused
    let moved_rows = vec![
        MovedRow {
            id: ongoing_id.to_string(),
            order: 1,
        },
        MovedRow {
            id: scheduled_id.to_string(),
            order: 2,
        },
    ];
    let bad_move = service
        .hooks()
        .get("ScheduledMaintenanceState")
        .ok_or("missing ScheduledMaintenanceState hook")?
        .on_before_move_in_list(
            ou_db_pg::HookContext {
                service: &service,
                table: tbl,
            },
            ongoing_id,
            &moved_rows,
            &owner,
        )
        .await;
    assert!(matches!(bad_move, Err(DbError::BadData(_))));

    // Built-in delete refused; custom delete allowed
    let del_builtin = service
        .delete_by(tbl, DeleteBy::by_id(ended_id, owner.clone()))
        .await;
    assert!(matches!(del_builtin, Err(DbError::BadData(_))));

    let deleted = service
        .delete_by(tbl, DeleteBy::by_id(custom_id, owner))
        .await?;
    assert_eq!(deleted, 1);

    Ok(())
}

#[tokio::test]
async fn security_case_status_and_priority_guards_and_in_use_checks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let status_tbl = table("SecurityCaseStatus")?;
    let priority_tbl = table("SecurityCasePriority")?;
    let root = InteractionProps::root();
    let owner = owner_props();

    // Seed statuses
    let new_st = create_id(
        &service,
        status_tbl,
        json!({ "projectId": PROJECT, "name": "New", "color": "#111111", "order": 1, "isNewStatus": true }),
        &root,
    )
    .await?;
    let _ack_st = create_id(
        &service,
        status_tbl,
        json!({ "projectId": PROJECT, "name": "Acknowledged", "color": "#222222", "order": 2, "isAcknowledgedStatus": true }),
        &root,
    )
    .await?;
    let _cont_st = create_id(
        &service,
        status_tbl,
        json!({ "projectId": PROJECT, "name": "Contained", "color": "#333333", "order": 3, "isContainedStatus": true }),
        &root,
    )
    .await?;
    let closed_st = create_id(
        &service,
        status_tbl,
        json!({ "projectId": PROJECT, "name": "Closed", "color": "#444444", "order": 4, "isClosedStatus": true }),
        &root,
    )
    .await?;

    // Custom status created without order goes above Closed (4 -> Closed bumped to 5)
    let triage_st = create_id(
        &service,
        status_tbl,
        json!({ "projectId": PROJECT, "name": "Triaging", "color": "#555555" }),
        &owner,
    )
    .await?;
    let (closed_order,): (i16,) =
        sqlx::query_as("SELECT \"order\" FROM \"SecurityCaseStatus\" WHERE _id = $1")
            .bind(closed_st)
            .fetch_one(&pool)
            .await?;
    assert_eq!(closed_order, 5);

    // Seed priorities
    let crit_pr = create_id(
        &service,
        priority_tbl,
        json!({ "projectId": PROJECT, "name": "Critical", "color": "#ff0000", "order": 1, "isCriticalPriority": true, "acknowledgeWithinInMinutes": 15 }),
        &root,
    )
    .await?;
    let _high_pr = create_id(
        &service,
        priority_tbl,
        json!({ "projectId": PROJECT, "name": "High", "color": "#ff8800", "order": 2, "isHighPriority": true }),
        &root,
    )
    .await?;

    // Invalid response targets are refused
    let zero_target = service
        .create(
            priority_tbl,
            row(json!({
                "projectId": PROJECT,
                "name": "CustomBad",
                "color": "#aaaaaa",
                "order": 3,
                "acknowledgeWithinInMinutes": 0
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(zero_target, Err(DbError::BadData(_))));

    let huge_target = service
        .create(
            priority_tbl,
            row(json!({
                "projectId": PROJECT,
                "name": "CustomTooBig",
                "color": "#aaaaaa",
                "order": 3,
                "containWithinInMinutes": 999_999
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(huge_target, Err(DbError::BadData(_))));

    // Valid custom priority
    let custom_pr = create_id(
        &service,
        priority_tbl,
        json!({
            "projectId": PROJECT,
            "name": "Elevated",
            "color": "#cccccc",
            "order": 3,
            "acknowledgeWithinInMinutes": 30,
            "containWithinInMinutes": 120
        }),
        &owner,
    )
    .await?;

    // Order violation on SecurityCaseStatus (putting New after Closed) refused
    let bad_st_order = service
        .update_by(
            status_tbl,
            UpdateBy::by_id(new_st, row(json!({ "order": 10 })), owner.clone()),
        )
        .await;
    assert!(matches!(bad_st_order, Err(DbError::BadData(_))));

    // Reference triage_st and custom_pr from a SecurityCase -> non-root delete must refuse!
    let case_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"SecurityCase\" (_id, version, \"projectId\", title, \"securityCaseStatusId\", \"securityCasePriorityId\") \
         VALUES ($1, 1, $2::uuid, 'Suspicious login', $3, $4)",
    )
    .bind(case_id)
    .bind(PROJECT)
    .bind(triage_st)
    .bind(custom_pr)
    .execute(&pool)
    .await?;

    // A status cases are in, or a priority cases are at or playbooks run from, is refused in
    // Node's words, by its name, and stays.
    let refused = |result: Result<u64, DbError>| match result {
        Err(DbError::BadData(message)) => Ok(message),
        other => Err(format!("{other:?}")),
    };
    assert_eq!(
        refused(
            service
                .delete_by(status_tbl, DeleteBy::by_id(triage_st, owner.clone()))
                .await
        )?,
        "\"Triaging\" can't be deleted: 1 case is in it. Move them to another status first, or archive it so nobody picks it again."
    );
    assert_eq!(
        refused(
            service
                .delete_by(priority_tbl, DeleteBy::by_id(custom_pr, owner.clone()))
                .await
        )?,
        "\"Elevated\" can't be deleted: 1 case is at it. Change them to another priority first, or archive it so nobody picks it again."
    );

    let pb_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"SecurityPlaybook\" (_id, version, \"projectId\", name, \"minimumSecurityCasePriorityId\") \
         VALUES ($1, 1, $2::uuid, 'AutoBlock', $3)",
    )
    .bind(pb_id)
    .bind(PROJECT)
    .bind(custom_pr)
    .execute(&pool)
    .await?;
    assert_eq!(
        refused(
            service
                .delete_by(priority_tbl, DeleteBy::by_id(custom_pr, owner.clone()))
                .await
        )?,
        "\"Elevated\" can't be deleted: 1 case is at it and 1 playbook runs from it. Change them to another priority first, or archive it so nobody picks it again."
    );

    // Move the case to built-ins: the playbook alone still holds the priority.
    sqlx::query(
        "UPDATE \"SecurityCase\" SET \"securityCaseStatusId\" = $1, \"securityCasePriorityId\" = $2 WHERE _id = $3",
    )
    .bind(new_st)
    .bind(crit_pr)
    .bind(case_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        refused(
            service
                .delete_by(priority_tbl, DeleteBy::by_id(custom_pr, owner.clone()))
                .await
        )?,
        "\"Elevated\" can't be deleted: 1 playbook runs from it. Change them to another priority first, or archive it so nobody picks it again."
    );
    let (kept,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM \"SecurityCasePriority\" WHERE _id = $1")
            .bind(custom_pr)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, 1);

    // Now triage_st is unused and deletes cleanly
    let deleted_st = service
        .delete_by(status_tbl, DeleteBy::by_id(triage_st, owner))
        .await?;
    assert_eq!(deleted_st, 1);

    Ok(())
}

#[tokio::test]
async fn label_duplicate_name_and_archivable_guard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let tbl = table("Label")?;
    let owner = owner_props();

    // Missing projectId on root create is refused
    let no_proj = service
        .create(
            tbl,
            row(json!({ "name": "Orphan", "color": "#123456" })),
            &InteractionProps::root(),
            vec![],
        )
        .await;
    assert!(matches!(no_proj, Err(DbError::BadData(_))));

    let lbl_id = create_id(
        &service,
        tbl,
        json!({ "projectId": PROJECT, "name": "Production", "color": "#112233" }),
        &owner,
    )
    .await?;

    // Case-insensitive duplicate name is refused with NameTaken
    let dup = service
        .create(
            tbl,
            row(json!({ "projectId": PROJECT, "name": "production", "color": "#445566" })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(dup, Err(DbError::NameTaken { .. })));

    // Archiving Label stamps archivedAt/archivedByUserId via archivable_value_guard
    let updated = service
        .update_by(
            tbl,
            UpdateBy::by_id(lbl_id, row(json!({ "isArchived": true })), owner.clone()),
        )
        .await?;
    assert_eq!(updated, 1);

    let found = service
        .find_by(
            tbl,
            Map::from_iter([("_id".to_string(), json!(lbl_id.to_string()))]),
            None,
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let archived_row = found.rows.first().ok_or("missing label row")?;
    assert_eq!(archived_row.get("isArchived"), Some(&Value::Bool(true)));

    // Creating a namesake of an archived label is refused by archivable_value_guard with where to unarchive it
    let archived_namesake = service
        .create(
            tbl,
            row(json!({ "projectId": PROJECT, "name": "Production", "color": "#778899" })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(
        archived_namesake,
        Err(DbError::NameTaken { message, .. }) if message.contains("Project Settings > Labels")
    ));

    // Unarchiving succeeds cleanly
    assert_eq!(
        service
            .update_by(
                tbl,
                UpdateBy::by_id(lbl_id, row(json!({ "isArchived": false })), owner),
            )
            .await?,
        1
    );

    Ok(())
}

/// A priority's response targets as Node's `checkResponseTargets` keeps them: a whole number of
/// minutes from 1 to a year, written as a number or as the text of one and stored as the number,
/// or empty for no target; anything else refused in its words, with nothing written.
#[tokio::test]
async fn a_priority_s_response_targets_are_minutes_from_one_to_a_year_or_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let priorities = table("SecurityCasePriority")?;
    let owner = owner_props();
    let targets = |id: Uuid| {
        sqlx::query_as::<_, (Option<i32>, Option<i32>)>(
            r#"SELECT "acknowledgeWithinInMinutes", "containWithinInMinutes" FROM "SecurityCasePriority" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
    };

    // Text of a number is kept as the number; an empty target is none.
    let id = create_id(
        &service,
        priorities,
        json!({ "projectId": PROJECT, "name": "Elevated", "color": "#cccccc", "acknowledgeWithinInMinutes": "30", "containWithinInMinutes": "" }),
        &owner,
    )
    .await?;
    assert_eq!(targets(id).await?, (Some(30), None));
    service
        .update_by(
            priorities,
            UpdateBy::by_id(
                id,
                row(json!({ "acknowledgeWithinInMinutes": "", "containWithinInMinutes": 525_600 })),
                owner.clone(),
            ),
        )
        .await?;
    assert_eq!(targets(id).await?, (None, Some(525_600)));

    // What is not a target is refused in Node's words, and nothing is written.
    let words = |name: &str| {
        format!("{name} must be a whole number of minutes from 1 to 525600 (a year), or empty for no target.")
    };
    for (data, refused) in [
        (
            json!({ "acknowledgeWithinInMinutes": 0 }),
            words("Acknowledge Within"),
        ),
        (
            json!({ "acknowledgeWithinInMinutes": 2.5 }),
            words("Acknowledge Within"),
        ),
        (
            json!({ "acknowledgeWithinInMinutes": "soon" }),
            words("Acknowledge Within"),
        ),
        (
            json!({ "acknowledgeWithinInMinutes": "  " }),
            words("Acknowledge Within"),
        ),
        (
            json!({ "containWithinInMinutes": 525_601 }),
            words("Contain Within"),
        ),
        (
            json!({ "containWithinInMinutes": true }),
            words("Contain Within"),
        ),
    ] {
        let mut create =
            row(json!({ "projectId": PROJECT, "name": "Refused", "color": "#dddddd" }));
        create.extend(row(data.clone()));
        match service.create(priorities, create, &owner, vec![]).await {
            Err(DbError::BadData(message)) => assert_eq!(message, refused, "{data}"),
            other => return Err(format!("{data}: {other:?}").into()),
        }
        match service
            .update_by(
                priorities,
                UpdateBy::by_id(id, row(data.clone()), owner.clone()),
            )
            .await
        {
            Err(DbError::BadData(message)) => assert_eq!(message, refused, "{data}"),
            other => return Err(format!("{data}: {other:?}").into()),
        }
    }
    let (refused_rows,): (i64,) =
        sqlx::query_as(r#"SELECT COUNT(*) FROM "SecurityCasePriority" WHERE "name" = 'Refused'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(refused_rows, 0);
    assert_eq!(targets(id).await?, (None, Some(525_600)));
    Ok(())
}
