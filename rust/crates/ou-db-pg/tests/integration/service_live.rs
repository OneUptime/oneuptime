//! `PgService` over `SqlxPgExecutor` against a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): every
//! read and write the service makes, answered as Node's TypeORM service answers it.

use async_trait::async_trait;
use ou_crypto::verify_password;
use ou_db_pg::{
    compute_move_in_list, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CreateBy,
    DbError, DeleteBy, HookContext, InteractionProps, ListChange, ListChanges, LockListExecRequest,
    ModelHooks, MovedRow, OnCreate, PgExecutor, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission, WorkflowTriggerEmitter,
    WorkflowTriggerEvent,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_wire::{bytes_of_buffer, hold_bytes};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const BLUE: &str = "22222222-2222-4222-8222-222222222222";
const RED: &str = "33333333-3333-4333-8333-333333333333";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const TEAM: &str = "55555555-5555-4555-8555-555555555555";
const POLICY: &str = "66666666-6666-4666-8666-666666666666";
const NO_LABEL: &str = "99999999-9999-4999-8999-999999999999";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

/// A project, two of its labels, a user and a team of it, and an on-call policy.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{BLUE}', 1, '{PROJECT}', 'Blue', 'blue', '#0000ff')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{RED}', 1, '{PROJECT}', 'Red', 'red', '#ff0000')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"OnCallDutyPolicy\" (_id, version, \"projectId\", name, slug) VALUES ('{POLICY}', 1, '{PROJECT}', 'Primary', 'primary')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// The labels the join table links `service` to, in id order.
async fn linked_labels(pool: &PgPool, service: Uuid) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT \"labelId\" FROM \"ServiceLabel\" WHERE \"serviceId\" = $1 ORDER BY \"labelId\"",
    )
    .bind(service)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id.to_string()).collect())
}

/// A user of the project holding `ProjectOwner`, and a member of the team.
fn project_owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.user_team_ids = vec![TEAM.to_string()];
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

fn list_change(add: &[&str], remove: &[&str]) -> Result<ListChanges, uuid::Error> {
    let ids = |list: &[&str]| {
        list.iter()
            .map(|id| Uuid::parse_str(id))
            .collect::<Result<Vec<_>, _>>()
    };
    let mut changes = BTreeMap::new();
    changes.insert(
        "labels".to_string(),
        ListChange {
            add: ids(add)?,
            remove: ids(remove)?,
        },
    );
    Ok(changes)
}

#[tokio::test]
async fn a_record_is_written_and_read_back_as_node_writes_and_reads_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let services = table("Service")?;
    let root = InteractionProps::root();

    // A create writes the row and the links of its list, and answers with the row.
    let created = service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Checkout API", "labels": [BLUE]}))?,
            &root,
            vec![],
        )
        .await?;
    let record = created.record;
    let id = Uuid::parse_str(record.get("_id").and_then(Value::as_str).ok_or("no _id")?)?;
    assert_eq!(record.get("name"), Some(&json!("Checkout API")));
    assert_eq!(record.get("version"), Some(&json!(1)));
    let slug = record
        .get("slug")
        .and_then(Value::as_str)
        .ok_or("no slug")?;
    assert!(
        slug.starts_with("checkout-api-") && slug.len() == "checkout-api-".len() + 10,
        "{slug}"
    );
    assert_eq!(linked_labels(&pool, id).await?, vec![BLUE.to_string()]);

    // A read of the row with its project and its labels: the related records come with
    // the columns asked for and their ids, as TypeORM loads them, and the column holding
    // the project's id only when it is asked for too.
    let select = object(
        json!({"name": true, "slug": true, "project": {"name": true}, "labels": {"name": true}}),
    )?;
    let found = service
        .find_by(
            services,
            object(json!({"_id": id.to_string()}))?,
            Some(&select),
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(found.rows.len(), 1);
    assert_eq!(
        Value::Object(found.rows[0].clone()),
        json!({
            "_id": id.to_string(),
            "name": "Checkout API",
            "slug": slug,
            "project": {"_id": PROJECT, "name": "Acme"},
            "labels": [{"_id": BLUE, "name": "Blue"}],
        })
    );
    let deeper = object(json!({
        "projectId": true,
        "defaultOnCallDutyPolicy": {"name": true},
        "labels": {"name": true, "project": {"name": true}},
    }))?;
    let nested = service
        .find_one_by_id(services, id, Some(&deeper), &root)
        .await?
        .ok_or("the service is gone")?;
    assert_eq!(
        Value::Object(nested),
        json!({
            "_id": id.to_string(),
            "projectId": PROJECT,
            "defaultOnCallDutyPolicy": null,
            "labels": [{"_id": BLUE, "name": "Blue", "project": {"_id": PROJECT, "name": "Acme"}}],
        })
    );

    // A second service; counts, capped and grouped.
    let payments = service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Payments"}))?,
            &root,
            vec![],
        )
        .await?
        .record;
    let payments = Uuid::parse_str(
        payments
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no _id")?,
    )?;
    let in_project = object(json!({"projectId": PROJECT}))?;
    let count = service
        .count_by(services, in_project.clone(), None, &root, false)
        .await?;
    assert_eq!((count.count, count.is_capped), (2, false));
    let capped = service
        .count_by(services, in_project.clone(), Some(1), &root, false)
        .await?;
    assert_eq!((capped.count, capped.is_capped), (1, true));
    let grouped = service
        .count_by_group(
            services,
            in_project.clone(),
            &["projectId".to_string()],
            &root,
            false,
        )
        .await?;
    assert!(!grouped.has_more);
    assert_eq!(grouped.groups.len(), 1);
    assert_eq!(grouped.groups[0].count, 2);
    assert_eq!(
        grouped.groups[0].values.get("projectId"),
        Some(&json!(PROJECT))
    );

    // A list sent whole in an update replaces the links; one changed entry by entry adds
    // and takes off only those entries (Node: TypeORM's save of the relation, and
    // updateRowWithListEntries).
    let renamed = service
        .update_one_by_id(
            services,
            id,
            object(json!({"name": "Checkout", "labels": [RED]}))?,
            None,
            &root,
        )
        .await?;
    assert_eq!(renamed, 1);
    assert_eq!(linked_labels(&pool, id).await?, vec![RED.to_string()]);
    let added = service
        .update_one_by_id(
            services,
            id,
            Map::new(),
            Some(list_change(&[BLUE], &[])?),
            &root,
        )
        .await?;
    assert_eq!(added, 1);
    assert_eq!(
        linked_labels(&pool, id).await?,
        vec![BLUE.to_string(), RED.to_string()]
    );
    let taken_off = service
        .update_one_by_id(
            services,
            id,
            Map::new(),
            Some(list_change(&[], &[RED])?),
            &root,
        )
        .await?;
    assert_eq!(taken_off, 1);
    assert_eq!(linked_labels(&pool, id).await?, vec![BLUE.to_string()]);
    let reread = service
        .find_one_by_id(services, id, Some(&select), &root)
        .await?
        .ok_or("the service is gone")?;
    assert_eq!(reread.get("name"), Some(&json!("Checkout")));
    assert_eq!(
        reread.get("labels"),
        Some(&json!([{"_id": BLUE, "name": "Blue"}]))
    );

    // A label deleted while still linked is not read with the service.
    service
        .update_one_by_id(
            services,
            id,
            Map::new(),
            Some(list_change(&[RED], &[])?),
            &root,
        )
        .await?;
    sqlx::query("UPDATE \"Label\" SET \"deletedAt\" = now() WHERE _id = $1")
        .bind(Uuid::parse_str(RED)?)
        .execute(&pool)
        .await?;
    let without_deleted = service
        .find_one_by_id(services, id, Some(&select), &root)
        .await?
        .ok_or("the service is gone")?;
    assert_eq!(
        without_deleted.get("labels"),
        Some(&json!([{"_id": BLUE, "name": "Blue"}]))
    );

    // Owners of the record, as the Owned scope reads them for the caller.
    sqlx::query("INSERT INTO \"ServiceOwnerUser\" (_id, version, \"projectId\", \"userId\", \"serviceId\") VALUES ($1, 1, $2, $3, $4)")
        .bind(Uuid::new_v4())
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(Uuid::parse_str(OWNER)?)
        .bind(id)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO \"ServiceOwnerTeam\" (_id, version, \"projectId\", \"teamId\", \"serviceId\") VALUES ($1, 1, $2, $3, $4)")
        .bind(Uuid::new_v4())
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(Uuid::parse_str(TEAM)?)
        .bind(id)
        .execute(&pool)
        .await?;
    let owners = service
        .owners_of(
            services,
            &project_owner(),
            &[TEAM.to_string()],
            &[id.to_string()],
        )
        .await?;
    let info = owners.get(&id.to_string()).ok_or("no ownership")?;
    assert!(info.is_owned_by_caller);
    assert_eq!(info.team_ids, vec![TEAM.to_string()]);
    let seen_by_root = service
        .owners_of(services, &root, &[], &[id.to_string()])
        .await?;
    assert!(seen_by_root
        .get(&id.to_string())
        .is_some_and(|i| !i.is_owned_by_caller));

    // A soft-deleted row (deletedAt set) is hidden by default and visible with include_deleted;
    // delete_one_by_id removes rows outright (matching Node's DatabaseService._deleteBy).
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(payments)
        .execute(&pool)
        .await?;
    assert!(service
        .find_one_by_id(services, payments, None, &root)
        .await?
        .is_none());
    let left = service
        .count_by(services, in_project.clone(), None, &root, false)
        .await?;
    assert_eq!(left.count, 1);
    let kept = service
        .count_by(services, in_project, None, &root, true)
        .await?;
    assert_eq!(kept.count, 2);
    assert_eq!(
        service
            .delete_one_by_id(services, payments, true, &root)
            .await?,
        1
    );
    assert_eq!(
        service.delete_one_by_id(services, id, false, &root).await?,
        1
    );
    let gone: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM \"Service\" WHERE _id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(gone.0, 0);
    assert!(linked_labels(&pool, id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_write_postgres_refuses_leaves_nothing_behind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let services = table("Service")?;
    let root = InteractionProps::root();
    let count_all = || service.count_by(services, Map::new(), None, &root, false);

    // A link to a label that is not there: the row is not written either. Written past the
    // hooks, as the check of the records a write names refuses the label before PostgreSQL.
    let mut past_hooks = InteractionProps::root();
    past_hooks.ignore_hooks = true;
    let missing = service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Search", "labels": [NO_LABEL]}))?,
            &past_hooks,
            vec![],
        )
        .await
        .err()
        .ok_or("a link to no label was written")?;
    assert_eq!(missing.http_status(), 400);
    assert_eq!(missing.to_string(), "This request references Label that does not exist. Please check the request and try again.");
    assert_eq!(count_all().await?.count, 0);

    // A second service of the same name in the project.
    service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Search"}))?,
            &root,
            vec![],
        )
        .await?;
    let taken = service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Search"}))?,
            &root,
            vec![],
        )
        .await
        .err()
        .ok_or("a taken name was written")?;
    assert!(matches!(taken, DbError::NameTaken { .. }), "{taken:?}");
    assert_eq!(count_all().await?.count, 1);

    // An update Postgres refuses writes none of the lists sent with it, and a list entry it
    // refuses undoes the row's write too.
    let ranking = service
        .create(
            services,
            object(json!({"projectId": PROJECT, "name": "Ranking", "labels": [BLUE]}))?,
            &root,
            vec![],
        )
        .await?
        .record;
    let id = Uuid::parse_str(ranking.get("_id").and_then(Value::as_str).ok_or("no _id")?)?;
    let renamed = service
        .update_one_by_id(
            services,
            id,
            object(json!({"name": "Search", "labels": [RED]}))?,
            None,
            &root,
        )
        .await
        .err()
        .ok_or("a taken name was written")?;
    assert!(matches!(renamed, DbError::NameTaken { .. }), "{renamed:?}");
    assert_eq!(linked_labels(&pool, id).await?, vec![BLUE.to_string()]);
    let no_label = service
        .update_one_by_id(
            services,
            id,
            object(json!({"description": "Ranks results"}))?,
            Some(list_change(&[NO_LABEL], &[BLUE])?),
            &past_hooks,
        )
        .await
        .err()
        .ok_or("a link to no label was written")?;
    assert_eq!(no_label.to_string(), "This request references Label that does not exist. Please check the request and try again.");
    let row = service
        .find_one_by_id(services, id, None, &root)
        .await?
        .ok_or("the service is gone")?;
    assert_eq!(
        (row.get("description"), row.get("version")),
        (Some(&Value::Null), Some(&json!(1)))
    );
    assert_eq!(linked_labels(&pool, id).await?, vec![BLUE.to_string()]);
    Ok(())
}

#[tokio::test]
async fn a_list_is_put_in_order_in_one_transaction() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor.clone(), PgServiceConfig::default());
    let rules = table("OnCallDutyPolicyEscalationRule")?;
    let root = InteractionProps::root();
    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (order, id) in (1i32..).zip(ids) {
        sqlx::query("INSERT INTO \"OnCallDutyPolicyEscalationRule\" (_id, version, \"projectId\", \"onCallDutyPolicyId\", name, \"order\") VALUES ($1, 1, $2, $3, $4, $5)")
            .bind(id)
            .bind(Uuid::parse_str(PROJECT)?)
            .bind(Uuid::parse_str(POLICY)?)
            .bind(format!("Rule {order}"))
            .bind(order)
            .execute(&pool)
            .await?;
    }
    let orders = || async {
        let rows: Vec<(Uuid, i32)> =
            sqlx::query_as("SELECT _id, \"order\" FROM \"OnCallDutyPolicyEscalationRule\"")
                .fetch_all(&pool)
                .await?;
        Ok::<_, sqlx::Error>(ids.map(|id| rows.iter().find(|(r, _)| *r == id).map(|(_, o)| *o)))
    };

    // The last rule into the first one's place: every rule moves one on.
    let moved = service.move_in_list(rules, ids[2], ids[0], &root).await?;
    assert_eq!(moved.column, "order");
    let expected = compute_move_in_list(
        &[
            (ids[0].to_string(), Some(1), None),
            (ids[1].to_string(), Some(2), None),
            (ids[2].to_string(), Some(3), None),
        ],
        &ids[2].to_string(),
        &ids[0].to_string(),
        false,
        false,
    )?;
    assert_eq!(moved.changed_rows, expected);
    assert_eq!(orders().await?, [Some(2), Some(3), Some(1)]);
    // Each row given another number is stamped as Node's move stamped it: its version one on.
    let versions: Vec<i32> =
        sqlx::query_scalar("SELECT version FROM \"OnCallDutyPolicyEscalationRule\" ORDER BY _id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(versions, [2, 2, 2]);

    // A move waits while another holds the list, then moves the list as that one left it:
    // nothing comes out half moved, or with two rules at one number.
    let list = LockListExecRequest {
        table: rules,
        column: "order".to_string(),
        list: vec![
            ("projectId".to_string(), json!(PROJECT)),
            ("onCallDutyPolicyId".to_string(), json!(POLICY)),
        ],
    };
    let held = executor.lock_list(&list).await?;
    let mut places: Vec<(String, Option<i64>)> = held
        .places()
        .iter()
        .map(|(id, order, _)| (id.clone(), *order))
        .collect();
    places.sort();
    let mut expected_places: Vec<(String, Option<i64>)> = ids
        .iter()
        .map(ToString::to_string)
        .zip([Some(2), Some(3), Some(1)])
        .collect();
    expected_places.sort();
    assert_eq!(places, expected_places);
    let mut waiting = std::pin::pin!(service.move_in_list(rules, ids[1], ids[2], &root));
    assert!(
        tokio::time::timeout(Duration::from_millis(500), waiting.as_mut())
            .await
            .is_err(),
        "a move went ahead while another held its list"
    );
    // The holder puts the first rule back on top: first, third, second.
    let changed = [
        MovedRow {
            id: ids[0].to_string(),
            order: 1,
        },
        MovedRow {
            id: ids[2].to_string(),
            order: 2,
        },
    ];
    held.write(&changed, &[]).await?;
    // The second rule then takes the third's place as it is now, the second.
    let moved = waiting.await?;
    assert_eq!(
        moved.changed_rows,
        [
            MovedRow {
                id: ids[1].to_string(),
                order: 2,
            },
            MovedRow {
                id: ids[2].to_string(),
                order: 3,
            },
        ]
    );
    assert_eq!(orders().await?, [Some(1), Some(2), Some(3)]);

    // A list let go without a write - a move its hooks refuse - keeps its numbers, and the next
    // move goes ahead at once.
    let held = executor.lock_list(&list).await?;
    drop(held);
    assert_eq!(orders().await?, [Some(1), Some(2), Some(3)]);
    let moved = tokio::time::timeout(
        Duration::from_secs(10),
        service.move_in_list(rules, ids[2], ids[0], &root),
    )
    .await??;
    assert_eq!(moved.changed_rows.len(), 3);
    assert_eq!(orders().await?, [Some(2), Some(3), Some(1)]);

    // The place of a rule of another policy is no place in this list: refused as Node refused it,
    // and nothing moves.
    let other_policy = Uuid::new_v4();
    let elsewhere = Uuid::new_v4();
    sqlx::query("INSERT INTO \"OnCallDutyPolicy\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Secondary', 'secondary')")
        .bind(other_policy)
        .bind(Uuid::parse_str(PROJECT)?)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO \"OnCallDutyPolicyEscalationRule\" (_id, version, \"projectId\", \"onCallDutyPolicyId\", name, \"order\") VALUES ($1, 1, $2, $3, 'Elsewhere', 1)")
        .bind(elsewhere)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(other_policy)
        .execute(&pool)
        .await?;
    let refused = service
        .move_in_list(rules, ids[0], elsewhere, &root)
        .await
        .err()
        .ok_or("a rule took the place of a rule of another policy")?;
    assert_eq!(refused.http_status(), 400);
    assert_eq!(
        refused.to_string(),
        "The escalation rule to move it to is not in the same list. Reload to see the list as it is now, and move it to the place of a escalation rule in its list."
    );
    assert_eq!(orders().await?, [Some(2), Some(3), Some(1)]);
    Ok(())
}

/// Many moves of one list at the same time, while somebody else holds a row of it: they wait for
/// their turn, and the requests of everybody else still get a connection of the same pool.
#[tokio::test]
async fn moves_that_wait_for_their_list_leave_the_pool_to_other_requests() -> TestResult {
    let (db, others) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&others).await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(5))
        .connect(db.url())
        .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let rules = table("OnCallDutyPolicyEscalationRule")?;
    let root = InteractionProps::root();
    let ids: Vec<Uuid> = (0..12).map(|_| Uuid::new_v4()).collect();
    for (order, id) in (1i32..).zip(&ids) {
        sqlx::query("INSERT INTO \"OnCallDutyPolicyEscalationRule\" (_id, version, \"projectId\", \"onCallDutyPolicyId\", name, \"order\") VALUES ($1, 1, $2, $3, $4, $5)")
            .bind(id)
            .bind(Uuid::parse_str(PROJECT)?)
            .bind(Uuid::parse_str(POLICY)?)
            .bind(format!("Rule {order}"))
            .bind(order)
            .execute(&others)
            .await?;
    }

    let mut holder = others.begin().await?;
    sqlx::query("SELECT 1 FROM \"OnCallDutyPolicyEscalationRule\" WHERE _id = $1 FOR UPDATE")
        .bind(ids[0])
        .execute(&mut *holder)
        .await?;
    let moves: Vec<_> = ids
        .iter()
        .skip(1)
        .map(|id| {
            let (service, root) = (Arc::clone(&service), root.clone());
            let (id, first) = (*id, ids[0]);
            tokio::spawn(async move { service.move_in_list(rules, id, first, &root).await })
        })
        .collect();
    let waiting = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
            .fetch_one(&others)
            .await
    };
    while waiting().await? == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Long enough for each of them to have come to the list.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let policies = table("OnCallDutyPolicy")?;
    let policy = Uuid::parse_str(POLICY)?;
    let asked = service.find_one_by_id(policies, policy, None, &root);
    let answered = tokio::time::timeout(Duration::from_secs(1), asked).await;
    assert!(
        matches!(&answered, Ok(Ok(Some(_)))),
        "another request found no connection: {answered:?}"
    );
    assert_eq!(waiting().await?, 1);

    // Once the row is let go, each of them has its turn.
    holder.rollback().await?;
    for moved in moves {
        moved.await??;
    }
    let orders: Vec<i32> = sqlx::query_scalar(
        "SELECT \"order\" FROM \"OnCallDutyPolicyEscalationRule\" ORDER BY \"order\"",
    )
    .fetch_all(&others)
    .await?;
    assert_eq!(orders, (1..=12).collect::<Vec<i32>>());
    Ok(())
}

#[tokio::test]
async fn owners_are_read_from_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let record = Uuid::new_v4();

    // An owner table that is not there is an error, not an empty answer.
    let executor = SqlxPgExecutor::new(pool.clone(), None);
    let err = executor
        .read_owners(
            "ServiceOwnerUser",
            "NoSuchOwnerTeam",
            "serviceId",
            &[record],
        )
        .await
        .err()
        .ok_or("a missing owner table read as no owners")?;
    assert_eq!(err.http_status(), 500);
    Ok(())
}

/// Fail-closed PostgreSQL-backed emitter mirroring `PgWorkflowTriggerEmitter::start_runs` (#14145):
/// reads `"isPrivate"` straight from Postgres (including soft-deleted rows) and records only
/// events for public records; any unreadable or missing row fails closed.
struct DbPrivacyCheckedWorkflowEmitter {
    pool: PgPool,
    started: Mutex<Vec<(String, String, String)>>,
    received: Mutex<Vec<WorkflowTriggerEvent>>,
}

impl DbPrivacyCheckedWorkflowEmitter {
    fn new(pool: PgPool) -> Self {
        Self {
            pool,
            started: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for DbPrivacyCheckedWorkflowEmitter {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        self.received.lock().push(event.clone());
        let is_private = match event.data.get("isPrivate").and_then(Value::as_bool) {
            Some(v) => Ok(Some(v)),
            None => {
                let sql = format!(
                    "SELECT \"isPrivate\" FROM \"{}\" WHERE \"_id\" = $1::uuid",
                    event.table_name
                );
                sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(&event.record_id)
                    .fetch_optional(&self.pool)
                    .await
            }
        };
        // Fail closed: only explicitly false starts workflows.
        if matches!(is_private, Ok(Some(false))) {
            self.started
                .lock()
                .push((event.table_name, event.trigger, event.record_id));
        }
    }
}

#[tokio::test]
async fn updates_and_soft_deletes_of_private_capable_records_report_workflows_and_emitter_filters_private(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    // Seed states and severities needed for Incident, Alert, IncidentEpisode, and AlertEpisode.
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    for (tbl, id, has_slug) in [
        ("IncidentState", inc_state, true),
        ("IncidentSeverity", inc_sev, true),
        ("AlertState", alert_state, false),
        ("AlertSeverity", alert_sev, true),
    ] {
        if has_slug {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO \"{tbl}\" (_id, version, \"projectId\", name, slug, color, \"order\") \
                 VALUES ($1, 1, '{PROJECT}', $2, $3, '#ff0000', 1)"
            )))
            .bind(id)
            .bind(tbl)
            .bind(format!("{tbl}-{id}"))
            .execute(&pool)
            .await?;
        } else {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO \"{tbl}\" (_id, version, \"projectId\", name, color, \"order\") \
                 VALUES ($1, 1, '{PROJECT}', $2, '#ff0000', 1)"
            )))
            .bind(id)
            .bind(tbl)
            .execute(&pool)
            .await?;
        }
    }

    let emitter = Arc::new(DbPrivacyCheckedWorkflowEmitter::new(pool.clone()));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            workflow_emitter: Some(emitter.clone()),
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();

    let cases: [(&str, Value); 4] = [
        (
            "Incident",
            json!({
                "projectId": PROJECT,
                "title": "API down",
                "currentIncidentStateId": inc_state.to_string(),
                "incidentSeverityId": inc_sev.to_string(),
            }),
        ),
        (
            "Alert",
            json!({
                "projectId": PROJECT,
                "title": "High CPU",
                "currentAlertStateId": alert_state.to_string(),
                "alertSeverityId": alert_sev.to_string(),
            }),
        ),
        (
            "IncidentEpisode",
            json!({
                "projectId": PROJECT,
                "title": "Checkout episode",
                "currentIncidentStateId": inc_state.to_string(),
            }),
        ),
        (
            "AlertEpisode",
            json!({
                "projectId": PROJECT,
                "title": "CPU episode",
                "currentAlertStateId": alert_state.to_string(),
            }),
        ),
    ];

    let mut expected_started: Vec<(String, String, String)> = Vec::new();
    for (name, base) in cases {
        let tbl = table(name)?;
        for is_private in [false, true] {
            let mut payload = object(base.clone())?;
            payload.insert("isPrivate".into(), json!(is_private));
            let created = service.create(tbl, payload, &root, Vec::new()).await?;
            let id = created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("created _id")?
                .to_string();
            let uuid = Uuid::parse_str(&id)?;

            // Update without `isPrivate` in patch.
            let updated = service
                .update_one_by_id(
                    tbl,
                    uuid,
                    object(json!({ "title": "Updated" }))?,
                    None,
                    &root,
                )
                .await?;
            assert_eq!(updated, 1);

            // Soft delete.
            let deleted = service.delete_one_by_id(tbl, uuid, false, &root).await?;
            assert_eq!(deleted, 1);

            if !is_private {
                expected_started.push((name.to_string(), "on-create".to_string(), id.clone()));
                expected_started.push((name.to_string(), "on-update".to_string(), id.clone()));
                expected_started.push((name.to_string(), "on-delete".to_string(), id));
            }
        }
    }

    // All 4 models x 2 privacy flags x 3 ops = 24 events reached the emitter, and ONLY the 12
    // public ones started workflows after querying Postgres!
    assert_eq!(emitter.received.lock().len(), 24);
    assert_eq!(*emitter.started.lock(), expected_started);
    Ok(())
}

/// Mimics `ou_domain_core::FileHooks`: captures the `file` value passed into `on_before_create`
/// and verifies non-empty uploads arrive as a `JSONFunctions` `Buffer` so malware scanning scans
/// the exact bytes Postgres stores (#14303).
struct CapturingFileScanHook {
    seen_values: Mutex<Vec<Value>>,
    scanned_bytes: Mutex<Vec<Vec<u8>>>,
}

impl CapturingFileScanHook {
    fn new() -> Self {
        Self {
            seen_values: Mutex::new(Vec::new()),
            scanned_bytes: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ModelHooks for CapturingFileScanHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(val) = create_by.data.get("file") {
            self.seen_values.lock().push(val.clone());
            if let Some(bytes) = bytes_of_buffer(val) {
                self.scanned_bytes.lock().push(bytes);
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn file_bytea_writes_reads_updates_relations_and_base64_hook_scanning_match_node(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    let scan_hook = Arc::new(CapturingFileScanHook::new());
    let mut hooks = PgHookRegistry::new();
    hooks.register("File", scan_hook.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let file_table = table("File")?;
    let user_table = table("User")?;
    let owner = project_owner();
    let root = InteractionProps::root();

    let png_bytes: Vec<u8> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    let png_wire = hold_bytes(&png_bytes);

    // 1. Create with JSONFunctions Buffer form (what Dashboard FilePicker / MarkdownEditor sends).
    let created_buf = service
        .create(
            file_table,
            object(json!({
                "name": "logo.png",
                "fileType": "image/png",
                "isPublic": true,
                "file": png_wire,
            }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(created_buf.record.get("file"), Some(&png_wire));
    let buf_id = Uuid::parse_str(
        created_buf
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("buf _id")?,
    )?;
    let raw_stored: Vec<u8> = sqlx::query_scalar("SELECT file FROM \"File\" WHERE _id = $1")
        .bind(buf_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(raw_stored, png_bytes);

    // Reading back via find_one_by_id decodes Postgres's `row_to_json` "\\x..." hex into Buffer form.
    let mut file_select = Map::new();
    file_select.insert("name".into(), json!(true));
    file_select.insert("file".into(), json!(true));
    let read_buf = service
        .find_one_by_id(file_table, buf_id, Some(&file_select), &root)
        .await?
        .ok_or("stored file missing")?;
    assert_eq!(read_buf.get("file"), Some(&png_wire));

    // 2. Create with base64 string payload -> hook receives Buffer form with decoded bytes,
    //    Postgres stores exact raw bytes, and read returns Buffer form.
    let created_b64 = service
        .create(
            file_table,
            object(json!({
                "name": "from-base64.png",
                "fileType": "image/png",
                "isPublic": false,
                "file": "iVBORw0KGgo=",
            }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(created_b64.record.get("file"), Some(&png_wire));
    let b64_id = Uuid::parse_str(
        created_b64
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("b64 _id")?,
    )?;
    let raw_b64: Vec<u8> = sqlx::query_scalar("SELECT file FROM \"File\" WHERE _id = $1")
        .bind(b64_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(raw_b64, png_bytes);
    let read_b64 = service
        .find_one_by_id(file_table, b64_id, Some(&file_select), &root)
        .await?
        .ok_or("base64 file missing")?;
    assert_eq!(read_b64.get("file"), Some(&png_wire));

    // Both uploads (Buffer and base64) delivered exact Buffer bytes to on_before_create!
    assert_eq!(
        *scan_hook.scanned_bytes.lock(),
        vec![png_bytes.clone(), png_bytes.clone()]
    );

    // 3. Empty base64 `""` -> hook still sees `""` (falsy, skipped by scanner), Postgres stores
    //    empty bytea `\\x`, and read decodes back to empty Buffer wire object.
    let empty_wire = hold_bytes(&[]);
    let created_empty = service
        .create(
            file_table,
            object(json!({
                "name": "empty.txt",
                "fileType": "text/plain",
                "isPublic": false,
                "file": "",
            }))?,
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(created_empty.record.get("file"), Some(&empty_wire));
    assert_eq!(scan_hook.seen_values.lock().last(), Some(&json!("")));
    let empty_id = Uuid::parse_str(
        created_empty
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("empty _id")?,
    )?;
    let read_empty = service
        .find_one_by_id(file_table, empty_id, Some(&file_select), &root)
        .await?
        .ok_or("empty file missing")?;
    assert_eq!(read_empty.get("file"), Some(&empty_wire));

    // 4. Update bytea with both base64 and Buffer wire objects.
    let updated_bytes = b"hello world!".to_vec();
    let updated_wire = hold_bytes(&updated_bytes);
    assert_eq!(
        service
            .update_one_by_id(
                file_table,
                b64_id,
                object(json!({ "file": "aGVsbG8gd29ybGQh" }))?,
                None,
                &root,
            )
            .await?,
        1
    );
    let read_updated = service
        .find_one_by_id(file_table, b64_id, Some(&file_select), &root)
        .await?
        .ok_or("updated file missing")?;
    assert_eq!(read_updated.get("file"), Some(&updated_wire));

    let bytes2 = vec![0x00, 0xff, 0x42];
    let wire2 = hold_bytes(&bytes2);
    assert_eq!(
        service
            .update_one_by_id(
                file_table,
                b64_id,
                object(json!({ "file": wire2 }))?,
                None,
                &root,
            )
            .await?,
        1
    );
    let read_updated2 = service
        .find_one_by_id(file_table, b64_id, Some(&file_select), &root)
        .await?
        .ok_or("updated2 file missing")?;
    assert_eq!(read_updated2.get("file"), Some(&wire2));

    // 5. Reading File through a relation (`User.profilePictureFile`) decodes nested bytea too!
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE \"User\" SET \"profilePictureId\" = $1 WHERE _id = '{OWNER}'"
    )))
    .bind(buf_id)
    .execute(&pool)
    .await?;
    let user_row = service
        .find_one_by_id(
            user_table,
            Uuid::parse_str(OWNER)?,
            Some(&object(json!({
                "email": true,
                "profilePictureFile": { "_id": true, "file": true }
            }))?),
            &root,
        )
        .await?
        .ok_or("owner user missing")?;
    assert_eq!(
        user_row
            .get("profilePictureFile")
            .and_then(|v| v.get("file")),
        Some(&png_wire)
    );

    // 6. Malformed Buffer and invalid base64 are refused with 400 BadData.
    for bad in [
        json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [137, 256] } }),
        json!("not!valid@base64"),
    ] {
        let err = service
            .create(
                file_table,
                object(json!({
                    "name": "bad.png",
                    "fileType": "image/png",
                    "isPublic": false,
                    "file": bad,
                }))?,
                &owner,
                Vec::new(),
            )
            .await
            .err()
            .ok_or("expected BadData refusal")?;
        assert!(matches!(err, DbError::BadData(_)), "got {err:?}");
    }
    Ok(())
}

/// Regression test for #14485: updating `User.password` with the Dashboard's
/// `{"_type": "HashedString", "value": "..."}` envelope hashes with a fresh `passwordSalt` +
/// scrypt so `ou_crypto::verify_password` accepts the new password and rejects the old one,
/// and `HashedString` envelopes unwrap and hash on `StatusPage.masterPassword` and
/// `Dashboard.masterPassword` too.
#[tokio::test]
async fn hashed_string_password_envelopes_hash_with_fresh_salt_on_user_and_unwrap_on_master_passwords(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    let config = PgServiceConfig::default();
    let secret = config.encryption_secret.clone();
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    let root = InteractionProps::root();
    let user_table = table("User")?;
    let status_page_table = table("StatusPage")?;
    let dashboard_table = table("Dashboard")?;
    let owner_uuid = Uuid::parse_str(OWNER)?;

    // 1. Seed an initial password on `User` (`OldSecret123!`).
    let init_updated = service
        .update_one_by_id(
            user_table,
            owner_uuid,
            object(json!({ "password": "OldSecret123!" }))?,
            None,
            &root,
        )
        .await?;
    assert_eq!(init_updated, 1);
    let (old_pw, old_salt): (Option<String>, Option<String>) =
        sqlx::query_as(r#"SELECT password, "passwordSalt" FROM "User" WHERE _id = $1"#)
            .bind(owner_uuid)
            .fetch_one(&pool)
            .await?;
    let old_pw = old_pw.ok_or("initial user password missing")?;
    let old_salt = old_salt.ok_or("initial user passwordSalt missing")?;
    assert!(old_pw.starts_with("scrypt$"), "old_pw={old_pw}");
    assert!(!old_salt.is_empty());
    assert!(verify_password(
        "OldSecret123!",
        &old_pw,
        Some(&old_salt),
        &secret
    )?);

    // 2. Dashboard Profile Password form updates `User.password` with a `HashedString` envelope
    //    (and no `passwordSalt`): must hash with a fresh `passwordSalt` + scrypt.
    let pw_updated = service
        .update_one_by_id(
            user_table,
            owner_uuid,
            object(json!({
                "password": {
                    "_type": "HashedString",
                    "value": "NewSecret123!",
                }
            }))?,
            None,
            &root,
        )
        .await?;
    assert_eq!(pw_updated, 1);
    let (new_pw, new_salt): (Option<String>, Option<String>) =
        sqlx::query_as(r#"SELECT password, "passwordSalt" FROM "User" WHERE _id = $1"#)
            .bind(owner_uuid)
            .fetch_one(&pool)
            .await?;
    let new_pw = new_pw.ok_or("updated user password missing")?;
    let new_salt = new_salt.ok_or("updated user passwordSalt missing")?;
    assert!(new_pw.starts_with("scrypt$"), "new_pw={new_pw}");
    assert_ne!(new_pw, "NewSecret123!");
    assert!(!new_pw.contains("HashedString"));
    assert!(!new_salt.is_empty());
    assert_ne!(
        new_salt, old_salt,
        "expected a fresh passwordSalt on update"
    );
    assert!(verify_password(
        "NewSecret123!",
        &new_pw,
        Some(&new_salt),
        &secret
    )?);
    assert!(!verify_password(
        "OldSecret123!",
        &new_pw,
        Some(&new_salt),
        &secret
    )?);

    // 3. `StatusPage.masterPassword` unwraps and hashes `HashedString` on create and update.
    let created_sp = service
        .create(
            status_page_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Password Protected Status Page",
                "masterPassword": {
                    "_type": "HashedString",
                    "value": "StatusSecret1!",
                },
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let sp_id = Uuid::parse_str(
        created_sp
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("status page _id")?,
    )?;
    let (sp_pw, sp_salt): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "StatusPage" WHERE _id = $1"#,
    )
    .bind(sp_id)
    .fetch_one(&pool)
    .await?;
    let sp_pw = sp_pw.ok_or("status page masterPassword missing")?;
    assert_ne!(sp_pw, "StatusSecret1!");
    assert!(!sp_pw.contains("HashedString"));
    // Salted at once, in the column's own salt column (Node's `hashSaltColumn`).
    assert!(sp_salt.is_some() && sp_pw.starts_with("scrypt$"), "{sp_pw}");
    assert!(verify_password(
        "StatusSecret1!",
        &sp_pw,
        sp_salt.as_deref(),
        &secret
    )?);
    assert!(!verify_password(
        "WrongSecret!",
        &sp_pw,
        sp_salt.as_deref(),
        &secret
    )?);

    assert_eq!(
        service
            .update_one_by_id(
                status_page_table,
                sp_id,
                object(json!({
                    "masterPassword": {
                        "_type": "HashedString",
                        "value": "StatusSecret2!",
                    }
                }))?,
                None,
                &root,
            )
            .await?,
        1
    );
    let (sp_pw2, sp_salt2): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "StatusPage" WHERE _id = $1"#,
    )
    .bind(sp_id)
    .fetch_one(&pool)
    .await?;
    let sp_pw2 = sp_pw2.ok_or("updated status page masterPassword missing")?;
    assert!(
        sp_salt2.is_some() && sp_pw2.starts_with("scrypt$"),
        "{sp_pw2}"
    );
    assert!(verify_password(
        "StatusSecret2!",
        &sp_pw2,
        sp_salt2.as_deref(),
        &secret
    )?);
    assert!(!verify_password(
        "StatusSecret1!",
        &sp_pw2,
        sp_salt2.as_deref(),
        &secret
    )?);

    // 4. `Dashboard.masterPassword` unwraps and hashes `HashedString` on create and update.
    let created_dash = service
        .create(
            dashboard_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Password Protected Dashboard",
                "dashboardViewConfig": {
                    "_type": "DashboardViewConfig",
                    "components": [],
                    "heightInDashboardUnits": 12,
                },
                "masterPassword": {
                    "_type": "HashedString",
                    "value": "DashboardSecret1!",
                },
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let dash_id = Uuid::parse_str(
        created_dash
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("dashboard _id")?,
    )?;
    let (dash_pw, dash_salt): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "Dashboard" WHERE _id = $1"#,
    )
    .bind(dash_id)
    .fetch_one(&pool)
    .await?;
    let dash_pw = dash_pw.ok_or("dashboard masterPassword missing")?;
    assert_ne!(dash_pw, "DashboardSecret1!");
    assert!(!dash_pw.contains("HashedString"));
    assert!(
        dash_salt.is_some() && dash_pw.starts_with("scrypt$"),
        "{dash_pw}"
    );
    assert!(verify_password(
        "DashboardSecret1!",
        &dash_pw,
        dash_salt.as_deref(),
        &secret
    )?);
    assert!(!verify_password(
        "WrongSecret!",
        &dash_pw,
        dash_salt.as_deref(),
        &secret
    )?);

    assert_eq!(
        service
            .update_one_by_id(
                dashboard_table,
                dash_id,
                object(json!({
                    "masterPassword": {
                        "_type": "HashedString",
                        "value": "DashboardSecret2!",
                    }
                }))?,
                None,
                &root,
            )
            .await?,
        1
    );
    let (dash_pw2, dash_salt2): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "masterPassword", "masterPasswordSalt" FROM "Dashboard" WHERE _id = $1"#,
    )
    .bind(dash_id)
    .fetch_one(&pool)
    .await?;
    let dash_pw2 = dash_pw2.ok_or("updated dashboard masterPassword missing")?;
    assert!(
        dash_salt2.is_some() && dash_pw2.starts_with("scrypt$"),
        "{dash_pw2}"
    );
    assert!(verify_password(
        "DashboardSecret2!",
        &dash_pw2,
        dash_salt2.as_deref(),
        &secret
    )?);
    assert!(!verify_password(
        "DashboardSecret1!",
        &dash_pw2,
        dash_salt2.as_deref(),
        &secret
    )?);
    Ok(())
}

/// Regression test for #16526: `OnWatchlist` and `NotOnWatchlist` are rejected on
/// PostgreSQL tables (even for valid watchlist UUIDs from another tenant) so callers
/// cannot probe `SecurityWatchlistItem` cross-tenant via PostgreSQL queries.
#[tokio::test]
async fn on_watchlist_and_not_on_watchlist_are_rejected_on_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let services = table("Service")?;
    let root = InteractionProps::root();

    // Seed a second victim project and a secret watchlist inside it.
    let victim_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug)
           VALUES ($1, 1, 'Victim Project', 'victim-project')"#,
    )
    .bind(victim_project)
    .execute(&pool)
    .await?;

    let watchlist_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (_id, version, "projectId", name, "entityType")
           VALUES ($1, 1, $2, 'Secret Victim IOCs', 'String')"#,
    )
    .bind(watchlist_id)
    .bind(victim_project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" (_id, version, "projectId", "securityWatchlistId", value)
           VALUES ($1, 1, $2, $3, 'secret-ioc.example')"#,
    )
    .bind(item_id)
    .bind(victim_project)
    .bind(watchlist_id)
    .execute(&pool)
    .await?;

    // Attacker creates a Service in their own project with the candidate string.
    service
        .create(
            services,
            object(json!({ "projectId": PROJECT, "name": "secret-ioc.example" }))?,
            &root,
            Vec::new(),
        )
        .await?;

    let select = object(json!({ "name": true }))?;
    for op in ["OnWatchlist", "NotOnWatchlist"] {
        let err = service
            .find_by(
                services,
                object(json!({
                    "projectId": PROJECT,
                    "name": { "_type": op, "value": watchlist_id.to_string() },
                }))?,
                Some(&select),
                None,
                0,
                10,
                &root,
                false,
            )
            .await
            .err()
            .ok_or_else(|| format!("expected {op} on PG table to be rejected"))?;
        assert_eq!(err.http_status(), 400);
        assert_eq!(
            err.to_string(),
            "A watchlist is matched only in a search of security events."
        );
    }
    Ok(())
}

#[tokio::test]
async fn archiving_stamps_and_clears_archived_at_and_preserves_unturned_rows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    );
    let slo_table = table("ServiceLevelObjective")?;
    let mut actor = InteractionProps::root();
    actor.user_id = Some(OWNER.to_string());

    let created = service
        .create(
            slo_table,
            object(json!({
                "projectId": PROJECT,
                "name": "API Availability",
                "targetPercentage": 99.9,
            }))?,
            &actor,
            vec![],
        )
        .await?
        .record;
    let slo_id = Uuid::parse_str(created["_id"].as_str().ok_or("missing _id")?)?;
    assert!(created.get("archivedAt").is_none_or(Value::is_null));

    // Archiving stamps archivedAt and archivedByUserId.
    let mut archive_props = InteractionProps::for_user(OWNER, Some(PROJECT));
    archive_props.is_master_admin = true;
    service
        .update_one_by_id(
            slo_table,
            slo_id,
            object(json!({ "isArchived": true }))?,
            None,
            &archive_props,
        )
        .await?;
    let archived = service
        .find_one_by_id(slo_table, slo_id, None, &actor)
        .await?
        .ok_or("archived SLO")?;
    assert_eq!(archived.get("isArchived"), Some(&json!(true)));
    let first_archived_at = archived
        .get("archivedAt")
        .and_then(Value::as_str)
        .ok_or("expected archivedAt to be stamped on archive")?
        .to_string();
    assert_eq!(archived.get("archivedByUserId"), Some(&json!(OWNER)));

    // Re-sending isArchived: true on an already-archived row keeps the original archivedAt.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    service
        .update_one_by_id(
            slo_table,
            slo_id,
            object(json!({ "isArchived": true, "name": "API Availability v2" }))?,
            None,
            &archive_props,
        )
        .await?;
    let still_archived = service
        .find_one_by_id(slo_table, slo_id, None, &actor)
        .await?
        .ok_or("still archived SLO")?;
    assert_eq!(
        still_archived.get("archivedAt").and_then(Value::as_str),
        Some(first_archived_at.as_str())
    );

    // Unarchiving clears both archivedAt and archivedByUserId back to null.
    service
        .update_one_by_id(
            slo_table,
            slo_id,
            object(json!({ "isArchived": false }))?,
            None,
            &archive_props,
        )
        .await?;
    let unarchived = service
        .find_one_by_id(slo_table, slo_id, None, &actor)
        .await?
        .ok_or("unarchived SLO")?;
    assert_eq!(unarchived.get("isArchived"), Some(&json!(false)));
    assert!(unarchived.get("archivedAt").is_none_or(Value::is_null));
    assert!(unarchived
        .get("archivedByUserId")
        .is_none_or(Value::is_null));

    Ok(())
}

/// "Is any of", and "is none of", on a column of each type. A list was bound as text whatever
/// the column was, so PostgreSQL refused it on a number, a date or a true/false, where Node's
/// took the column's own type.
#[tokio::test]
async fn a_list_is_compared_with_a_column_of_any_type() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    for (name, cores, cpu, healthy, memory, seen) in [
        (
            "web-1",
            4,
            12.5,
            true,
            8_589_934_592_i64,
            "2026-12-17T09:00:00Z",
        ),
        (
            "web-2",
            8,
            80.0,
            false,
            17_179_869_184,
            "2026-12-17T10:00:00Z",
        ),
        (
            "web-3",
            16,
            33.25,
            true,
            34_359_738_368,
            "2026-12-17T11:00:00Z",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier",
                   "cpuCores", "latestCpuPercent", "isCollectorHealthy", "totalMemoryBytes",
                   "lastSeenAt")
               VALUES (gen_random_uuid(), 1, $1::uuid, $2, $2, $2, $3, $4, $5, $6, $7::timestamptz)"#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(cores)
        .bind(cpu)
        .bind(healthy)
        .bind(memory)
        .bind(seen)
        .execute(&pool)
        .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    );
    let hosts = async |column: &str, operator: &str, list: Value| {
        let mut query = Map::new();
        query.insert(
            column.to_string(),
            json!({ "_type": operator, "value": list }),
        );
        let select = object(json!({ "name": true }))?;
        let sort = object(json!({ "name": "ASC" }))?;
        let found = service
            .find_by(
                table("Host")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                10,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok::<Vec<String>, String>(
            found
                .rows
                .iter()
                .filter_map(|row| row["name"].as_str().map(str::to_string))
                .collect(),
        )
    };
    for (column, list) in [
        ("cpuCores", json!([4, "16", 99])),
        ("latestCpuPercent", json!([12.5, "33.25"])),
        ("isCollectorHealthy", json!([true])),
        (
            "totalMemoryBytes",
            json!([8_589_934_592_i64, 34_359_738_368_i64]),
        ),
        (
            "lastSeenAt",
            json!([
                "2026-12-17T09:00:00.000Z",
                { "_type": "DateTime", "value": "2026-12-17T11:00:00.000Z" },
            ]),
        ),
        ("hostIdentifier", json!(["web-1", "web-3"])),
    ] {
        let found = hosts(column, "Includes", list.clone()).await?;
        assert_eq!(found, ["web-1", "web-3"], "{column}");
        let others = hosts(column, "IncludesNone", list).await?;
        assert_eq!(others, ["web-2"], "{column}");
    }
    // What the column cannot hold is refused, as it is of an equality.
    for (column, list, refused) in [
        (
            "cpuCores",
            json!([4, "many"]),
            "cpuCores must be a whole number.",
        ),
        (
            "latestCpuPercent",
            json!(["half"]),
            "Invalid numeric value for column 'latestCpuPercent'.",
        ),
        (
            "cpuCores",
            json!([null]),
            "Invalid value for column 'cpuCores'. Expected a scalar text, number, or boolean value.",
        ),
    ] {
        assert_eq!(
            hosts(column, "Includes", list).await,
            Err(refused.to_string())
        );
    }
    Ok(())
}

/// Regression test for #14404 & #14405:
/// 1. Reading `LlmProvider`, `ExternalMcpServer`, and `InventoryItem` with default `select` (None)
///    computes all 8 `@VirtualColumn` fields in PostgreSQL without 500s.
/// 2. Creating a record missing a required column returns `400 BadData` naming the field.
/// 3. Updating a record with an empty string `""` for a secret column preserves the existing
///    encrypted secret and its lookup hash.
#[tokio::test]
async fn virtual_columns_required_fields_and_empty_secret_update_hold_on_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let project_id = PROJECT;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let root = InteractionProps::root();

    // 1. LlmProvider.hasAdditionalParams computed on live PG (default select = None).
    let llm_table = table("LlmProvider")?;
    let llm = service
        .create(
            llm_table,
            object(json!({
                "projectId": project_id,
                "name": "OpenAI Prod",
                "llmType": "OpenAI",
                "additionalParams": { "reasoning_effort": "high" },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let llm_id = Uuid::parse_str(llm["_id"].as_str().ok_or("llm _id")?)?;
    let read_llm = service
        .find_one_by_id(llm_table, llm_id, None, &root)
        .await?
        .ok_or("llm row")?;
    assert_eq!(read_llm.get("hasAdditionalParams"), Some(&json!(true)));

    // 2. ExternalMcpServer.headerNames computed on live PG (default select = None).
    let mcp_table = table("ExternalMcpServer")?;
    let mcp = service
        .create(
            mcp_table,
            object(json!({
                "projectId": project_id,
                "name": "Prod MCP",
                "url": "https://mcp.example.com",
                "transport": "StreamableHTTP",
                "authType": "CustomHeaders",
                "headers": { "X-Api-Key": "secret-1", "Authorization": "Bearer xyz" },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let mcp_id = Uuid::parse_str(mcp["_id"].as_str().ok_or("mcp _id")?)?;
    let read_mcp = service
        .find_one_by_id(mcp_table, mcp_id, None, &root)
        .await?
        .ok_or("mcp row")?;
    assert_eq!(
        read_mcp.get("headerNames"),
        Some(&json!("Authorization, X-Api-Key"))
    );

    // 3. InventoryItem virtual columns + count_by_group on live PG.
    let inv_table = table("InventoryItem")?;
    let inv = service
        .create(
            inv_table,
            object(json!({
                "projectId": project_id,
                "entityKey": "vmware.vm:vm-101",
                "entityType": "vmware.vm",
                "name": "checkout-vm-1",
                "source": "discovered",
                "lastSeenAt": chrono::Utc::now().to_rfc3339(),
                "descriptiveAttributes": {
                    "vcenter.cluster.name": "  cluster-alpha  ",
                    "vcenter.host.name": "esx-node-07",
                    "vcenter.datacenter.name": "dc-us-east",
                    "android.os.security_patch": "2020-01-01",
                    "oneuptime.agent.permissions.missing": "none",
                },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let inv_id = Uuid::parse_str(inv["_id"].as_str().ok_or("inv _id")?)?;
    let read_inv = service
        .find_one_by_id(inv_table, inv_id, None, &root)
        .await?
        .ok_or("inv row")?;
    assert_eq!(read_inv.get("inventoryStatus"), Some(&json!("live")));
    assert_eq!(
        read_inv.get("placementCluster"),
        Some(&json!("cluster-alpha"))
    );
    assert_eq!(read_inv.get("placementHost"), Some(&json!("esx-node-07")));
    assert_eq!(
        read_inv.get("placementDatacenter"),
        Some(&json!("dc-us-east"))
    );
    assert_eq!(
        read_inv.get("securityPatchStatus"),
        Some(&json!("outOfDate"))
    );
    assert_eq!(
        read_inv.get("agentPermissionsStatus"),
        Some(&json!("granted"))
    );

    let grouped = service
        .count_by_group(
            inv_table,
            object(json!({ "projectId": project_id }))?,
            &["placementCluster".to_string()],
            &root,
            false,
        )
        .await?;
    assert_eq!(grouped.groups.len(), 1);
    assert_eq!(
        grouped.groups[0].values.get("placementCluster"),
        Some(&json!("cluster-alpha"))
    );
    assert_eq!(grouped.groups[0].count, 1);

    // 4. Missing required field returns 400 BadData naming the column (not 500 PG 23502).
    let label_table = table("Label")?;
    let missing_err = service
        .create(
            label_table,
            object(json!({ "projectId": project_id, "color": "#22c55e" }))?,
            &root,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected missing required field error")?;
    match missing_err {
        DbError::BadData(msg) => {
            assert!(msg.contains("name is required"), "unexpected msg: {msg}");
        }
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // 5. Empty secret "" on update preserves the stored secret and its lookup hash (#14405).
    let key_table = table("TelemetryIngestionKey")?;
    let raw_secret = Uuid::new_v4().to_string();
    let created_key = service
        .create(
            key_table,
            object(json!({
                "projectId": project_id,
                "name": "Prod Ingest Key",
                "secretKey": raw_secret,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let key_id = Uuid::parse_str(created_key["_id"].as_str().ok_or("key _id")?)?;
    let before_hash: Option<String> = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(key_id)
    .fetch_one(&pool)
    .await?;
    assert!(before_hash.as_deref().is_some_and(|h| !h.is_empty()));

    service
        .update_one_by_id(
            key_table,
            key_id,
            object(json!({ "name": "Prod Ingest Key v2", "secretKey": "" }))?,
            None,
            &root,
        )
        .await?;
    let after_hash: Option<String> = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(key_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_hash, before_hash);
    let read_key = service
        .find_one_by_id(key_table, key_id, None, &root)
        .await?
        .ok_or("key row")?;
    assert_eq!(read_key.get("name"), Some(&json!("Prod Ingest Key v2")));
    assert_eq!(read_key.get("secretKey"), Some(&json!(raw_secret)));

    Ok(())
}

/// The changes a service announces, in their order.
#[derive(Default)]
struct RecordingAnnouncer(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for RecordingAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

impl RecordingAnnouncer {
    /// How often it was told since it was last asked that what `project` uses changed.
    fn usage_changes(&self, project: Uuid) -> usize {
        let told = std::mem::take(&mut *self.0.lock());
        let changed = AccessChange::ProjectUsageChanged {
            project_id: project.to_string(),
        };
        told.iter().filter(|change| **change == changed).count()
    }
}

/// The products menu of everybody in a project hears of the first record of a product and of the
/// last one gone, and of no other (#17123).
#[tokio::test]
async fn a_products_first_record_and_its_last_one_gone_are_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ours, theirs) = (Uuid::new_v4(), Uuid::new_v4());
    for project in [ours, theirs] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project)
        .bind(project.to_string())
        .execute(&pool)
        .await?;
    }
    let told = Arc::new(RecordingAnnouncer::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(told.clone());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
    .with_access_changes(relay);
    let root = InteractionProps::root();
    let fleets = table("IoTFleet")?;
    let make = async |table: &'static PgTableDescriptor, project: Uuid, mut data: Value| {
        data["projectId"] = json!(project.to_string());
        let made = service
            .create(table, object(data)?, &root, Vec::new())
            .await?;
        let id = made.record["_id"].as_str().ok_or("no _id")?;
        Ok::<_, Box<dyn std::error::Error>>(Uuid::parse_str(id)?)
    };
    let fleet = |name: &str| json!({ "name": name, "slug": Uuid::new_v4().to_string() });

    // The first of each project, once.
    let first = make(fleets, ours, fleet("Trackers")).await?;
    assert_eq!(told.usage_changes(ours), 1);
    let second = make(fleets, ours, fleet("Freezers")).await?;
    assert_eq!(told.usage_changes(ours), 0);
    make(fleets, theirs, fleet("Trackers")).await?;
    assert_eq!(told.usage_changes(theirs), 1);

    // One is left after the first delete, none after the second.
    service
        .delete_one_by_id(fleets, first, false, &root)
        .await?;
    assert_eq!(told.usage_changes(ours), 0);
    service
        .delete_one_by_id(fleets, second, false, &root)
        .await?;
    assert_eq!(told.usage_changes(ours), 1);

    // Set up again, then deleted for good in every project at once.
    make(fleets, ours, fleet("Trackers")).await?;
    assert_eq!(told.usage_changes(ours), 1);
    let all = DeleteBy::new(object(json!({ "name": "Trackers" }))?, root.clone());
    service.hard_delete_by(fleets, all).await?;
    let changes: Vec<AccessChange> = std::mem::take(&mut *told.0.lock());
    let mut projects: Vec<String> = changes
        .into_iter()
        .filter_map(|change| match change {
            AccessChange::ProjectUsageChanged { project_id } => Some(project_id),
            _ => None,
        })
        .collect();
    projects.sort();
    let mut both = vec![ours.to_string(), theirs.to_string()];
    both.sort();
    assert_eq!(projects, both);

    // Several first ones made at once: another is there already when the oldest asks, and the
    // oldest still tells.
    sqlx::query(
        r#"INSERT INTO "IoTFleet" (_id, version, "projectId", name, slug, "createdAt")
           VALUES ($1, 1, $2, 'Made with it', $3, now() + interval '1 hour')"#,
    )
    .bind(Uuid::new_v4())
    .bind(ours)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;
    make(fleets, ours, fleet("Trackers")).await?;
    assert_eq!(told.usage_changes(ours), 1);

    // A record its product does not count changes nothing; one that it counts does.
    let items = table("InventoryItem")?;
    let item = |is_archived: bool| {
        json!({
            "entityType": "host",
            "entityKey": Uuid::new_v4().to_string(),
            "isArchived": is_archived,
        })
    };
    make(items, ours, item(true)).await?;
    assert_eq!(told.usage_changes(ours), 0);
    make(items, ours, item(false)).await?;
    assert_eq!(told.usage_changes(ours), 1);

    // Network counts its sites beside its devices: the first of either is told, and the last of
    // both (#22009).
    let (sites, devices) = (table("NetworkSite")?, table("NetworkDevice")?);
    let site = make(sites, ours, fleet("Store 042")).await?;
    assert_eq!(told.usage_changes(ours), 1);
    let mut router = fleet("Router");
    router["hostname"] = json!("192.0.2.1");
    let router = make(devices, ours, router).await?;
    assert_eq!(told.usage_changes(ours), 0);
    service.delete_one_by_id(sites, site, false, &root).await?;
    assert_eq!(told.usage_changes(ours), 0);
    service
        .delete_one_by_id(devices, router, false, &root)
        .await?;
    assert_eq!(told.usage_changes(ours), 1);
    Ok(())
}

/// Verifies `#14406` Finding 5 (deleting records cleans up unheld attached files
/// and custom-field files while preserving files still held elsewhere),
/// `#14421` Finding 7 (`PublishedImages` toggles `File.isPublic` and `ShownImages`
/// records references), and `#14486` Finding 8 (`ProjectUsageChanged` announced on
/// first record of a switchable product).
#[tokio::test]
async fn delete_cleans_unheld_files_published_images_toggle_and_usage_announced() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    let announcer = Arc::new(RecordingAnnouncer::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(announcer.clone());

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
    .with_access_changes(relay);
    let root = InteractionProps::root();

    // Seed IncidentState + IncidentSeverity for creating incidents.
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', 1, true)"#,
    )
    .bind(inc_state_id)
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;

    // 1. ProjectUsageChanged announced on first Incident, NOT repeated on second Incident.
    let inc_table = table("Incident")?;
    let inc1_res = service
        .create(
            inc_table,
            object(json!({
                "projectId": PROJECT,
                "title": "First Incident",
                "currentIncidentStateId": inc_state_id.to_string(),
                "incidentSeverityId": inc_sev_id.to_string(),
                "isVisibleOnStatusPage": false,
                "incidentNumber": 1,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc1_id = Uuid::parse_str(inc1_res.record["_id"].as_str().ok_or("inc1 _id")?)?;
    assert_eq!(
        *announcer.0.lock(),
        vec![AccessChange::ProjectUsageChanged {
            project_id: PROJECT.to_string()
        }]
    );

    let inc2_res = service
        .create(
            inc_table,
            object(json!({
                "projectId": PROJECT,
                "title": "Second Incident",
                "currentIncidentStateId": inc_state_id.to_string(),
                "incidentSeverityId": inc_sev_id.to_string(),
                "isVisibleOnStatusPage": false,
                "incidentNumber": 2,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    let inc2_id = Uuid::parse_str(inc2_res.record["_id"].as_str().ok_or("inc2 _id")?)?;
    assert_eq!(
        announcer.0.lock().len(),
        1,
        "second record of same table must not re-announce ProjectUsageChanged"
    );

    // 2. Attached files & custom-field files deleted on delete ONLY when unheld (`#14406` Finding 5).
    let file_table = table("File")?;
    let make_file = |name: &str, token: &str| {
        object(json!({
            "projectId": PROJECT,
            "name": name,
            "fileType": "image/png",
            "isPublic": false,
            "imageAccessToken": token,
            "file": hold_bytes(&[0x89, 0x50, 0x4e, 0x47]),
        }))
    };
    let sole_attach = Uuid::parse_str(
        service
            .create(
                file_table,
                make_file("sole.png", "tok_sole_attach_1234567890")?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("sole _id")?,
    )?;
    let shared_attach = Uuid::parse_str(
        service
            .create(
                file_table,
                make_file("shared.png", "tok_shared_attach_12345678")?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("shared _id")?,
    )?;
    let cf_file = Uuid::parse_str(
        service
            .create(
                file_table,
                make_file("cf.png", "tok_custom_field_123456789")?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("cf _id")?,
    )?;
    let pub_img_token = "tok_published_img_abcdef1234567890";
    let pub_img_file = Uuid::parse_str(
        service
            .create(
                file_table,
                make_file("pub.png", pub_img_token)?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("pub _id")?,
    )?;

    // Attach sole_attach + shared_attach to note1 on inc1, and shared_attach to note2 on inc2.
    let note_table = table("IncidentInternalNote")?;
    let note1_id = Uuid::parse_str(
        service
            .create(
                note_table,
                object(json!({
                    "projectId": PROJECT,
                    "incidentId": inc1_id.to_string(),
                    "note": "internal note 1",
                }))?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("note1 _id")?,
    )?;
    let note2_id = Uuid::parse_str(
        service
            .create(
                note_table,
                object(json!({
                    "projectId": PROJECT,
                    "incidentId": inc2_id.to_string(),
                    "note": "internal note 2",
                }))?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("note2 _id")?,
    )?;
    for (nid, fid) in [
        (note1_id, sole_attach),
        (note1_id, shared_attach),
        (note2_id, shared_attach),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentInternalNoteFile" ("incidentInternalNoteId", "fileId") VALUES ($1, $2)"#,
        )
        .bind(nid)
        .bind(fid)
        .execute(&pool)
        .await?;
    }

    // Store cf_file in inc1.customFields AND embed pub_img_token in inc1.description while visible.
    service
        .update_one_by_id(
            inc_table,
            inc1_id,
            object(json!({
                "isVisibleOnStatusPage": true,
                "description": format!("Status diagram: ![img](/file/image/access-token/{pub_img_token})"),
                "customFields": { "attachment": cf_file.to_string() },
            }))?,
            None,
            &root,
        )
        .await?;

    // ShownImages recorded inc1 -> pub_img_file AND PublishedImages flipped isPublic = true!
    let shown_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ShownImage" WHERE "fileId" = $1 AND "recordTableName" = 'Incident' AND "recordId" = $2"#,
    )
    .bind(pub_img_file)
    .bind(inc1_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(shown_count, 1, "ShownImage row must be recorded on write");
    let is_pub_after_publish: bool =
        sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(pub_img_file)
            .fetch_one(&pool)
            .await?;
    assert!(
        is_pub_after_publish,
        "PublishedImages must mark File.isPublic = true when visible incident shows token"
    );

    // Also show pub_img_token on a StatusPageAnnouncement (now visible) so deleting inc1 keeps it public.
    let ann_table = table("StatusPageAnnouncement")?;
    let ann_id = Uuid::parse_str(
        service
            .create(
                ann_table,
                object(json!({
                    "projectId": PROJECT,
                    "title": "Public update",
                    "description": format!("See ![img](/file/image/access-token/{pub_img_token})"),
                    "showAnnouncementAt": "2020-01-01T00:00:00.000Z",
                }))?,
                &root,
                Vec::new(),
            )
            .await?
            .record["_id"]
            .as_str()
            .ok_or("ann _id")?,
    )?;

    // Delete inc1 -> sole_attach and cf_file MUST be deleted, shared_attach MUST stay,
    // and pub_img_file MUST stay public while announcement still shows it!
    service
        .delete_one_by_id(inc_table, inc1_id, false, &root)
        .await?;

    let exists = |fid: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM "File" WHERE "_id" = $1)"#)
                .bind(fid)
                .fetch_one(&pool)
                .await
        }
    };
    assert!(
        !exists(sole_attach).await?,
        "unheld note attachment must be deleted with incident"
    );
    assert!(
        !exists(cf_file).await?,
        "unheld customFields file must be deleted with incident"
    );
    assert!(
        exists(shared_attach).await?,
        "attachment still held by note2 must stay"
    );
    let still_pub: bool = sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
        .bind(pub_img_file)
        .fetch_one(&pool)
        .await?;
    assert!(
        still_pub,
        "image still shown by announcement must remain public"
    );

    // Delete the announcement -> now nothing published shows pub_img_token -> File.isPublic flips back to false!
    service
        .delete_one_by_id(ann_table, ann_id, false, &root)
        .await?;
    let pub_after_all_deleted: bool =
        sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(pub_img_file)
            .fetch_one(&pool)
            .await?;
    assert!(
        !pub_after_all_deleted,
        "image must return to isPublic = false once no published record shows it"
    );

    Ok(())
}

#[tokio::test]
async fn a_read_in_one_project_is_of_that_project_whatever_its_query_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    const PROJECT_B: &str = "77777777-7777-4777-8777-777777777777";
    const STATUS_A: &str = "77777777-7777-4777-8777-777777777771";
    const STATUS_B: &str = "77777777-7777-4777-8777-777777777772";
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT_B}', 1, 'Beta', 'beta')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, \"isOperationalState\", \"priority\") VALUES ('{STATUS_A}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', true, 1)"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, \"isOperationalState\", \"priority\") VALUES ('{STATUS_B}', 1, '{PROJECT_B}', 'Operational', 'operational-b', '#00ff00', true, 1)"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitor_table = table("Monitor")?;
    let root = InteractionProps::root();

    service
        .create(
            monitor_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Alpha Monitor",
                "monitorType": "Manual",
                "currentMonitorStatusId": STATUS_A,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;
    service
        .create(
            monitor_table,
            object(json!({
                "projectId": PROJECT_B,
                "name": "Beta Monitor",
                "monitorType": "Manual",
                "currentMonitorStatusId": STATUS_B,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;

    // 1. Unauthorized caller in PROJECT querying PROJECT_B MUST get 422 NotAuthorized, not Ok([]).
    let no_perms = InteractionProps::for_user(OWNER, Some(PROJECT));
    let denied = service
        .find_by(
            monitor_table,
            object(json!({ "projectId": PROJECT_B }))?,
            None,
            None,
            0,
            10,
            &no_perms,
            false,
        )
        .await
        .err()
        .ok_or("unauthorized caller must receive NotAuthorized on cross-tenant filter")?;
    assert!(matches!(denied, DbError::NotAuthorized(_)), "{denied:?}");

    // 2. Whoever may read gets PROJECT's monitor and no other, whatever project the query names
    //    (#17043): counted, and grouped, the same.
    let owner = project_owner();
    let select = object(json!({ "name": true }))?;
    for named in [
        json!(PROJECT),
        json!(PROJECT_B),
        Value::Null,
        json!({ "_type": "NotEqual", "value": PROJECT }),
        json!({ "_type": "Includes", "value": [PROJECT_B] }),
        json!({ "_type": "Includes", "value": [PROJECT, PROJECT_B] }),
        json!({ "_type": "IsNull" }),
    ] {
        let query = object(json!({ "projectId": named }))?;
        let found = service
            .find_by(
                monitor_table,
                query.clone(),
                Some(&select),
                None,
                0,
                10,
                &owner,
                false,
            )
            .await?;
        assert_eq!(found.rows.len(), 1, "{named}");
        assert_eq!(found.rows[0].get("name"), Some(&json!("Alpha Monitor")));
        let counted = service
            .count_by(monitor_table, query.clone(), None, &owner, false)
            .await?;
        assert_eq!(counted.count, 1, "{named}");
        let grouped = service
            .count_by_group(
                monitor_table,
                query,
                &["currentMonitorStatusId".to_string()],
                &owner,
                false,
            )
            .await?;
        assert_eq!(
            serde_json::to_value(&grouped)?["groups"],
            json!([{ "values": { "currentMonitorStatusId": STATUS_A }, "count": 1 }]),
            "{named}"
        );
    }

    Ok(())
}

/// Regression test for #21710: writing a JSON object or array into a freeform text/markdown column
/// saves it as compact JSON text (matching Node's TypeORM/`pg` driver) on both create and update,
/// while filters and typed columns refuse structured values and name the offending column.
#[tokio::test]
async fn json_objects_and_arrays_write_as_text_and_refusals_name_the_column() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let root = InteractionProps::root();

    let label_table = table("Label")?;
    let created_label = service
        .create(
            label_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Webhook Label",
                "color": "#ff0000",
                "description": {"a": 1, "nested": [true, null]},
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let label_id = Uuid::parse_str(created_label["_id"].as_str().ok_or("label _id")?)?;
    assert_eq!(
        created_label.get("description"),
        Some(&json!("{\"a\":1,\"nested\":[true,null]}"))
    );
    let read_label = service
        .find_one_by_id(label_table, label_id, None, &root)
        .await?
        .ok_or("label row")?;
    assert_eq!(
        read_label.get("description"),
        Some(&json!("{\"a\":1,\"nested\":[true,null]}"))
    );

    // Updating a freeform text column with an array stores JSON text as well.
    service
        .update_one_by_id(
            label_table,
            label_id,
            object(json!({ "description": ["first", {"second": 2}] }))?,
            None,
            &root,
        )
        .await?;
    let updated_label = service
        .find_one_by_id(label_table, label_id, None, &root)
        .await?
        .ok_or("updated label")?;
    assert_eq!(
        updated_label.get("description"),
        Some(&json!("[\"first\",{\"second\":2}]"))
    );

    // Writing a webhook body object into Incident.description and Incident.rootCause saves JSON
    // text on create and update.
    let severity_table = table("IncidentSeverity")?;
    let severity = service
        .create(
            severity_table,
            object(json!({
                "projectId": PROJECT,
                "name": "SEV1",
                "color": "#ff0000",
                "order": 1,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let severity_id = severity["_id"].as_str().ok_or("severity _id")?;
    let state_table = table("IncidentState")?;
    let state = service
        .create(
            state_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Investigating",
                "color": "#ffaa00",
                "order": 1,
                "isCreatedState": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let state_id = state["_id"].as_str().ok_or("state _id")?;
    let incident_table = table("Incident")?;
    let incident = service
        .create(
            incident_table,
            object(json!({
                "projectId": PROJECT,
                "title": "Webhook incident",
                "description": {"k": "v", "n": [1, null]},
                "rootCause": {"x": 1},
                "incidentSeverityId": severity_id,
                "currentIncidentStateId": state_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let incident_id = Uuid::parse_str(incident["_id"].as_str().ok_or("incident _id")?)?;
    assert_eq!(
        incident.get("description"),
        Some(&json!("{\"k\":\"v\",\"n\":[1,null]}"))
    );
    assert_eq!(incident.get("rootCause"), Some(&json!("{\"x\":1}")));
    let read_incident = service
        .find_one_by_id(incident_table, incident_id, None, &root)
        .await?
        .ok_or("incident row")?;
    assert_eq!(
        read_incident.get("description"),
        Some(&json!("{\"k\":\"v\",\"n\":[1,null]}"))
    );
    assert_eq!(read_incident.get("rootCause"), Some(&json!("{\"x\":1}")));

    // Filters on text columns still refuse plain objects and name the column.
    let filter_err = service
        .find_by(
            label_table,
            object(json!({ "projectId": PROJECT, "description": {"a": 1} }))?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await
        .err()
        .ok_or("expected filter refusal")?;
    assert_eq!(
        filter_err,
        DbError::BadData(
            "Invalid value for column 'description'. Expected a scalar text, number, or boolean value."
                .to_string()
        )
    );

    // Typed string columns refuse structured values and name the column.
    let color_err = service
        .create(
            label_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Bad Color Label",
                "color": {"hex": "#ff0000"},
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected typed column refusal")?;
    assert_eq!(
        color_err,
        DbError::BadData(
            "Invalid value for column 'color'. Expected a scalar text, number, or boolean value."
                .to_string()
        )
    );

    // Length limits apply to the serialized JSON text too.
    let oversized = "x".repeat(520);
    let len_err = service
        .create(
            label_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Too Long JSON Label",
                "color": "#00ff00",
                "description": {"payload": oversized},
            }))?,
            &root,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected length refusal")?;
    assert!(
        matches!(len_err, DbError::BadData(ref msg) if msg.contains("description")),
        "unexpected error: {len_err:?}"
    );

    Ok(())
}

/// Regression for #21751: `PgService` cleans NUL bytes in text and jsonb columns once on create
/// and update (`\0` -> `U+FFFD`), and refuses NUL bytes in filter predicates with `400 BadData`
/// instead of letting PostgreSQL return a 500 UTF-8 error.
#[tokio::test]
async fn pg_service_cleans_nul_on_write_and_rejects_nul_in_filters() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let root = InteractionProps::root();
    let team_table = table("Team")?;

    // 1. Create with NUL byte in text column cleans it to U+FFFD rather than failing with 500.
    let created = service
        .create(
            team_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Alpha\0Team",
                "description": "line1\0line2",
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let team_id_str = created
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing team _id")?
        .to_string();
    let team_id = Uuid::parse_str(&team_id_str)?;
    assert_eq!(created.get("name"), Some(&json!("Alpha\u{FFFD}Team")));
    assert_eq!(
        created.get("description"),
        Some(&json!("line1\u{FFFD}line2"))
    );

    // 2. Update with NUL byte in text column cleans it too.
    service
        .update_one_by_id(
            team_table,
            team_id,
            object(json!({ "name": "Beta\0Team" }))?,
            None,
            &root,
        )
        .await?;
    let stored_name: String =
        sqlx::query_scalar(r#"SELECT "name" FROM "Team" WHERE "_id" = $1::uuid"#)
            .bind(&team_id_str)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_name, "Beta\u{FFFD}Team");

    // 3. Create with NUL byte in a JSONB column cleans keys and nested string values.
    let monitor_status_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1::uuid, 1, $2::uuid, 'Up', 'up', '#00ff00', true, 1)"#,
    )
    .bind(&monitor_status_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let monitor_table = table("Monitor")?;
    let created_mon = service
        .create(
            monitor_table,
            object(json!({
                "projectId": PROJECT,
                "name": "Mon\0One",
                "monitorType": "Manual",
                "currentMonitorStatusId": monitor_status_id,
                "customFields": { "k\0ey": "val\0ue" },
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    assert_eq!(created_mon.get("name"), Some(&json!("Mon\u{FFFD}One")));
    assert_eq!(
        created_mon.get("customFields"),
        Some(&json!({ "k\u{FFFD}ey": "val\u{FFFD}ue" }))
    );

    // 4. Filters containing a NUL byte are refused with 400 BadData across equality, Search,
    //    Includes, and JSON column predicates.
    for bad_query in [
        json!({ "projectId": PROJECT, "name": "Beta\0Team" }),
        json!({ "projectId": PROJECT, "name": { "_type": "Search", "value": "Beta\0" } }),
        json!({ "projectId": PROJECT, "name": { "_type": "Includes", "value": ["Beta\0Team"] } }),
        json!({ "projectId": PROJECT, "customFields": { "k\0ey": "val" } }),
        json!({ "projectId": PROJECT, "customFields": { "key": "val\0ue" } }),
    ] {
        let target_table = if bad_query.get("customFields").is_some() {
            monitor_table
        } else {
            team_table
        };
        let err = service
            .find_by(
                target_table,
                object(bad_query.clone())?,
                None,
                None,
                0,
                10,
                &root,
                false,
            )
            .await;
        assert!(
            matches!(err, Err(DbError::BadData(_))),
            "expected BadData for filter {bad_query}, got {err:?}"
        );
    }

    Ok(())
}
