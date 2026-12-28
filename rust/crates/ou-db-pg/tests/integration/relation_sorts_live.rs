//! A list's sort through a relation and `{ direction, nulls }` against a real PostgreSQL (#15417):
//! the orders the Dashboard's list widgets send when a viewer sorts a column - a monitor list by
//! status (its status's place in the project's list), any text column Z to A with the monitors
//! that hold none last - read as Node's TypeORM read them, a related record that is deleted holding
//! no value.

use ou_db_pg::{
    DbError, FindBy, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const DOWN: &str = "22222222-2222-4222-8222-222222222222";
const DEGRADED: &str = "33333333-3333-4333-8333-333333333333";
const UP: &str = "44444444-4444-4444-8444-444444444444";
const RETIRED: &str = "55555555-5555-4555-8555-555555555555";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

/// A project's statuses, worst first by their priority, one of them deleted, and a monitor in each,
/// some with a description.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut statements = vec![format!(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"
    )];
    for (id, name, priority) in [
        (UP, "Operational", 1),
        (DEGRADED, "Degraded", 2),
        (DOWN, "Offline", 3),
        (RETIRED, "Retired", 4),
    ] {
        statements.push(format!(
            "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{id}', 1, '{PROJECT}', '{name}', '{}', '#16a34a', {priority})",
            name.to_lowercase()
        ));
    }
    for (name, status, description) in [
        ("api", DOWN, Some("checks the API")),
        ("web", UP, None),
        ("db", DEGRADED, Some("checks the database")),
        ("cron", RETIRED, None),
        ("cache", UP, Some("checks the cache")),
    ] {
        let description = description.map_or("NULL".to_string(), |text| format!("'{text}'"));
        statements.push(format!(
            "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, description, \"monitorType\", \"currentMonitorStatusId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{name}', '{name}', {description}, 'Manual', '{status}')"
        ));
    }
    // The status a monitor is in is deleted: it holds no status to sort by.
    statements.push(format!(
        "UPDATE \"MonitorStatus\" SET \"deletedAt\" = now() WHERE _id = '{RETIRED}'"
    ));
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_list_reads_the_order_its_widget_sends() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitors = table("Monitor")?;
    let root = InteractionProps::root();
    let select = object(json!({ "name": true }))?;
    let names = |sort: Value, order: &[&str]| {
        let service = &service;
        let select = &select;
        let root = &root;
        let order: Vec<String> = order.iter().map(|key| (*key).to_string()).collect();
        async move {
            let sort = object(sort)?;
            let mut find = FindBy::new(object(json!({ "projectId": PROJECT }))?, root.clone());
            find.select = Some(select.clone());
            if !order.is_empty() {
                find.sort_keys = Some(order);
            }
            find.sort = Some(sort);
            find.limit = 100;
            let found = service.find_with(monitors, find).await?;
            Ok::<Vec<String>, Box<dyn std::error::Error>>(
                found
                    .rows
                    .iter()
                    .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect(),
            )
        }
    };

    // By status, worst first, a monitor whose status is gone last; then by name.
    assert_eq!(
        names(
            json!({
                "currentMonitorStatus": { "priority": { "direction": "DESC", "nulls": "LAST" } },
                "name": "ASC",
            }),
            &["currentMonitorStatus", "name"],
        )
        .await?,
        vec!["api", "db", "cache", "web", "cron"]
    );
    // Best first: the one with no status still last, as asked.
    assert_eq!(
        names(
            json!({
                "currentMonitorStatus": { "priority": { "direction": "ASC", "nulls": "LAST" } },
                "name": "ASC",
            }),
            &["currentMonitorStatus", "name"],
        )
        .await?,
        vec!["cache", "web", "db", "api", "cron"]
    );
    // Postgres's own place without `nulls`: first when descending.
    assert_eq!(
        names(
            json!({ "currentMonitorStatus": { "priority": "DESC" } }),
            &[],
        )
        .await?
        .first()
        .map(String::as_str),
        Some("cron")
    );
    // A text column Z to A, the monitors that hold none at the bottom.
    assert_eq!(
        names(
            json!({ "description": { "direction": "DESC", "nulls": "LAST" } }),
            &[],
        )
        .await?[..3],
        ["db", "cache", "api"]
    );
    // By a related record's name, and through it by its project's.
    assert_eq!(
        names(
            json!({ "currentMonitorStatus": { "name": "ASC" }, "name": "ASC" }),
            &["currentMonitorStatus", "name"],
        )
        .await?,
        vec!["db", "api", "cache", "web", "cron"]
    );
    assert_eq!(
        names(
            json!({ "project": { "name": "ASC" }, "name": "DESC" }),
            &["project", "name"],
        )
        .await?,
        vec!["web", "db", "cron", "cache", "api"]
    );
    Ok(())
}

fn project_caller(user_id: &str, perms: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Live Postgres verification for #16095: single-hop and multi-hop nested relation sorts
/// refuse blocked and ungranted callers with `DbError::NotAuthorized` while permitted callers
/// receive the correctly ordered rows.
#[tokio::test]
async fn relation_sorts_enforce_rbac_on_single_and_multi_hop_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let alice = "66666666-6666-4666-8666-666666666666";
    let zoe = "77777777-7777-4777-8777-777777777777";
    let team = "88888888-8888-4888-8888-888888888888";
    let mon_alpha = "99999999-9999-4999-8999-999999999991";
    let mon_zulu = "99999999-9999-4999-8999-999999999992";
    let alert_state = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    let alert_severity = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";

    let statements = [
        format!(
            "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"
        ),
        format!(
            "INSERT INTO \"User\" (_id, version, name, email, slug, \"isMasterAdmin\", \"isBlocked\", \"isDisabled\", \"isPasswordGenerated\", \"twoFactorAuthEnabled\", \"isCompanyPhoneNumberAddedByAdmin\") \
             VALUES ('{alice}', 1, 'Alice', 'alice@example.com', 'alice', false, false, false, false, false, false), \
                    ('{zoe}', 1, 'Zoe', 'zoe@example.com', 'zoe', false, false, false, false, false, false)"
        ),
        format!(
            "INSERT INTO \"AIAgent\" (_id, version, \"projectId\", name, slug, key, \"aiAgentVersion\", \"isGlobalAIAgent\", \"isDefault\", \"createdByUserId\") \
             VALUES (gen_random_uuid(), 1, '{PROJECT}', 'zoe-agent', 'zoe-agent', 'k-zoe', '1.0.0', false, false, '{zoe}'), \
                    (gen_random_uuid(), 1, '{PROJECT}', 'alice-agent', 'alice-agent', 'k-alice', '1.0.0', false, false, '{alice}')"
        ),
        format!(
            "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) \
             VALUES ('{UP}', 1, '{PROJECT}', 'Alpha', 'alpha', '#16a34a', 1), \
                    ('{DOWN}', 1, '{PROJECT}', 'Zulu', 'zulu', '#dc2626', 2)"
        ),
        format!(
            "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") \
             VALUES ('{mon_alpha}', 1, '{PROJECT}', 'm-alpha', 'm-alpha', 'Manual', '{UP}'), \
                    ('{mon_zulu}', 1, '{PROJECT}', 'm-zulu', 'm-zulu', 'Manual', '{DOWN}')"
        ),
        format!(
            "INSERT INTO \"AlertState\" (_id, version, \"projectId\", name, color, \"order\", \"isArchived\") \
             VALUES ('{alert_state}', 1, '{PROJECT}', 'Triggered', '#dc2626', 1, false)"
        ),
        format!(
            "INSERT INTO \"AlertSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isArchived\") \
             VALUES ('{alert_severity}', 1, '{PROJECT}', 'Critical', 'critical', '#dc2626', 1, false)"
        ),
        format!(
            "INSERT INTO \"Alert\" (_id, version, \"projectId\", title, \"monitorId\", \"currentAlertStateId\", \"alertSeverityId\", \"isOwnerNotifiedOfAlertCreation\") \
             VALUES (gen_random_uuid(), 1, '{PROJECT}', 'alert-zulu', '{mon_zulu}', '{alert_state}', '{alert_severity}', false), \
                    (gen_random_uuid(), 1, '{PROJECT}', 'alert-alpha', '{mon_alpha}', '{alert_state}', '{alert_severity}', false)"
        ),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    // 1. Single-hop relation sort on `AIAgent.createdByUser` (requires `ProjectOwner`).
    let ai_agent = table("AIAgent")?;
    let agent_select = object(json!({ "name": true }))?;
    let by_creator_name = object(json!({ "createdByUser": { "name": "ASC" } }))?;
    let by_creator_id = object(json!({ "createdByUser": { "_id": "ASC" } }))?;

    // Ungranted caller (`ReadProjectAIAgent` only) -> 403 NotAuthorized on both `name` and `_id`.
    let agent_reader = project_caller(alice, vec![UserPermission::allow("ReadProjectAIAgent")]);
    for sort in [&by_creator_name, &by_creator_id] {
        let err = service
            .find_by(
                ai_agent,
                object(json!({ "projectId": PROJECT }))?,
                Some(&agent_select),
                Some(sort),
                0,
                50,
                &agent_reader,
                false,
            )
            .await
            .err()
            .ok_or("expected 403 for ungranted AIAgent.createdByUser sort")?;
        assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");
    }

    // Blocked caller (`ProjectOwner` + table-wide block on `ProjectOwner`) -> 403 NotAuthorized.
    let blocked_owner = project_caller(
        alice,
        vec![
            UserPermission::allow("ReadProjectAIAgent"),
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner").with_team(team, Some("SecOps")),
        ],
    );
    let err = service
        .find_by(
            ai_agent,
            object(json!({ "projectId": PROJECT }))?,
            Some(&agent_select),
            Some(&by_creator_name),
            0,
            50,
            &blocked_owner,
            false,
        )
        .await
        .err()
        .ok_or("expected 403 for blocked AIAgent.createdByUser sort")?;
    assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");

    // Permitted caller (`ProjectOwner`) succeeds and returns rows ordered by creator name.
    let owner = project_caller(alice, vec![UserPermission::allow("ProjectOwner")]);
    let found = service
        .find_by(
            ai_agent,
            object(json!({ "projectId": PROJECT }))?,
            Some(&agent_select),
            Some(&by_creator_name),
            0,
            50,
            &owner,
            false,
        )
        .await?;
    let names: Vec<&str> = found
        .rows
        .iter()
        .filter_map(|r| r.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(names, vec!["alice-agent", "zoe-agent"]);

    // 2. Multi-hop nested relation sort on `Alert -> monitor -> currentMonitorStatus`.
    let alert = table("Alert")?;
    let alert_select = object(json!({ "title": true }))?;
    let by_monitor_name = object(json!({ "monitor": { "name": "ASC" } }))?;
    let by_status_name =
        object(json!({ "monitor": { "currentMonitorStatus": { "name": "ASC" } } }))?;
    let by_status_id = object(json!({ "monitor": { "currentMonitorStatus": { "_id": "ASC" } } }))?;

    // Ungranted inner relation caller (`ReadAlert` only): single-hop `monitor.name` passes,
    // multi-hop `monitor.currentMonitorStatus.{name,_id}` fails with 403 NotAuthorized.
    let alert_only = project_caller(alice, vec![UserPermission::allow("ReadAlert")]);
    let single_hop_ok = service
        .find_by(
            alert,
            object(json!({ "projectId": PROJECT }))?,
            Some(&alert_select),
            Some(&by_monitor_name),
            0,
            50,
            &alert_only,
            false,
        )
        .await?;
    assert_eq!(single_hop_ok.rows.len(), 2);

    for sort in [&by_status_name, &by_status_id] {
        let err = service
            .find_by(
                alert,
                object(json!({ "projectId": PROJECT }))?,
                Some(&alert_select),
                Some(sort),
                0,
                50,
                &alert_only,
                false,
            )
            .await
            .err()
            .ok_or("expected 403 for ungranted nested Alert.monitor.currentMonitorStatus sort")?;
        assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");
    }

    // Blocked inner relation caller (`ReadAlert` + `ReadProjectMonitor` + block `ReadProjectMonitor`).
    let blocked_monitor = project_caller(
        alice,
        vec![
            UserPermission::allow("ReadAlert"),
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::block("ReadProjectMonitor").with_team(team, Some("SecOps")),
        ],
    );
    let err = service
        .find_by(
            alert,
            object(json!({ "projectId": PROJECT }))?,
            Some(&alert_select),
            Some(&by_status_name),
            0,
            50,
            &blocked_monitor,
            false,
        )
        .await
        .err()
        .ok_or("expected 403 for blocked nested Alert.monitor.currentMonitorStatus sort")?;
    assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");

    // Permitted caller (`ReadAlert` + `ReadProjectMonitor`) succeeds and gets ordered alerts.
    let alert_and_monitor = project_caller(
        alice,
        vec![
            UserPermission::allow("ReadAlert"),
            UserPermission::allow("ReadProjectMonitor"),
        ],
    );
    let found = service
        .find_by(
            alert,
            object(json!({ "projectId": PROJECT }))?,
            Some(&alert_select),
            Some(&by_status_name),
            0,
            50,
            &alert_and_monitor,
            false,
        )
        .await?;
    let titles: Vec<&str> = found
        .rows
        .iter()
        .filter_map(|r| r.get("title").and_then(Value::as_str))
        .collect();
    assert_eq!(titles, vec!["alert-alpha", "alert-zulu"]);

    Ok(())
}
