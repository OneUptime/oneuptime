//! The service's SQL, and the refusals Postgres answers it with, against a real PostgreSQL
//! holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, PlanType,
    PostgresErrorTranslator, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";
const MONITOR_STATUS: &str = "66666666-6666-4666-8666-666666666666";

const INSERT_SERVICE: &str = "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) \
     VALUES ($1::uuid, 1, $2::uuid, $3, $4)";

async fn insert_project(pool: &PgPool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $1)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The refusal of a write a real Postgres raised, as the service would answer it.
async fn refusal(
    pool: &PgPool,
    sql: &str,
    binds: &[&str],
    table: &str,
) -> Result<DbError, Box<dyn std::error::Error>> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for bind in binds {
        query = query.bind(*bind);
    }
    match query.execute(pool).await {
        Ok(_) => Err(format!("Postgres wrote what it should refuse: {sql}").into()),
        Err(err) => Ok(PostgresErrorTranslator::translate_sqlx(&err, Some(table))),
    }
}

#[tokio::test]
async fn a_refused_write_is_told_by_the_key_postgres_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_project(&pool, PROJECT).await?;
    sqlx::query(INSERT_SERVICE)
        .bind("22222222-2222-4222-8222-222222222222")
        .bind(PROJECT)
        .bind("checkout")
        .bind("checkout-1")
        .execute(&pool)
        .await?;

    // A second service of the same name in the project: the name is taken.
    let taken = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "33333333-3333-4333-8333-333333333333",
            PROJECT,
            "checkout",
            "checkout-2",
        ],
        "Service",
    )
    .await?;
    let DbError::NameTaken {
        key_columns,
        constraint,
        ..
    } = &taken
    else {
        return Err(format!("expected the name taken, got {taken:?}").into());
    };
    assert_eq!(key_columns, &["projectId", "name"]);
    assert_eq!(
        constraint.as_deref(),
        Some("IDX_80cd6d06b0ab8fbce9fea6d3bc")
    );
    assert_eq!(
        taken.to_string(),
        "A Service with the same Project Id, Name already exists. Please use different values and try again."
    );

    // A service of a project that is not there names the table it is missing from.
    let missing = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "44444444-4444-4444-8444-444444444444",
            NO_PROJECT,
            "cart",
            "cart",
        ],
        "Service",
    )
    .await?;
    assert_eq!(
        missing.to_string(),
        "This request references Project that does not exist. Please check the request and try again."
    );

    // A monitor status a template still changes monitors to: archive it instead, when the
    // status's own service deletes it; the general words when another delete reached it.
    sqlx::query(
        "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) \
         VALUES ($1::uuid, 1, $2::uuid, 'Degraded', 'degraded', '#ffaa00', 2)",
    )
    .bind(MONITOR_STATUS)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"ScheduledMaintenanceTemplate\" \
         (_id, version, \"projectId\", title, slug, \"templateName\", \"changeMonitorStatusToId\") \
         VALUES ($1::uuid, 1, $2::uuid, 'Upgrade', 'upgrade', 'Upgrade', $3::uuid)",
    )
    .bind("55555555-5555-4555-8555-555555555555")
    .bind(PROJECT)
    .bind(MONITOR_STATUS)
    .execute(&pool)
    .await?;
    let delete = "DELETE FROM \"MonitorStatus\" WHERE _id = $1::uuid";
    let own = refusal(&pool, delete, &[MONITOR_STATUS], "MonitorStatus").await?;
    assert_eq!(
        own.to_string(),
        "This monitor status can't be deleted while Scheduled Maintenance Template records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    let reached = refusal(&pool, delete, &[MONITOR_STATUS], "Project").await?;
    assert_eq!(
        reached.to_string(),
        "This item cannot be deleted because Scheduled Maintenance Template records still reference it. Please delete those records first, and then try again."
    );

    // A value Postgres cannot read as a uuid.
    let bad_id = refusal(&pool, delete, &["not-a-uuid"], "MonitorStatus").await?;
    assert_eq!(bad_id.http_status(), 400);
    assert!(bad_id
        .to_string()
        .starts_with("An ID in this request is not valid."));
    Ok(())
}

/// Live PostgreSQL regression tests for Audit Round 5:
/// - `A5-T1-01`: Owner-pinned `UserSMS` read with `select: { phone: true }` (omitting `userId`)
///   returns `phone` intact for regular users, while unpinned read selecting `phone` fails 403.
/// - `A5-T1-08`: JSONB `customFields` predicates handle mixed numeric/non-numeric rows without
///   `22P02`, compare numeric strings numerically (`"25" > "10"` and `"9" < "10"`), keep JSON
///   `null` values on `NotEqual`, and drop empty `Includes([])` as `TRUE`.
#[tokio::test]
async fn audit5_owner_only_pinned_read_and_jsonb_custom_fields_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_project(&pool, PROJECT).await?;

    let u1 = "aaaaaaaa-1111-4111-8111-111111111111";
    let u2 = "bbbbbbbb-2222-4222-8222-222222222222";
    for (uid, email, slug) in [
        (u1, "alice@example.com", "alice-u1"),
        (u2, "bob@example.com", "bob-u2"),
    ] {
        sqlx::query(
            "INSERT INTO \"User\" (_id, version, email, name, slug) VALUES ($1::uuid, 1, $2, $2, $3)",
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    let sms1 = "cccccccc-1111-4111-8111-111111111111";
    let sms2 = "cccccccc-2222-4222-8222-222222222222";
    for (id, uid, phone) in [(sms1, u1, "+15550001111"), (sms2, u2, "+15550002222")] {
        sqlx::query(
            "INSERT INTO \"UserSMS\" (_id, version, \"projectId\", \"userId\", phone, \"verificationCode\", \"isVerified\") \
             VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, '123456', true)",
        )
        .bind(id)
        .bind(PROJECT)
        .bind(uid)
        .bind(phone)
        .execute(&pool)
        .await?;
    }

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let user_sms = find_table("UserSMS").ok_or("UserSMS")?;

    let make_user = |uid: &str, perm: &str| {
        let mut props = InteractionProps::for_user(uid, Some(PROJECT));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(perm)],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };

    let member_props = make_user(u1, "ProjectMember");
    let owner_props = make_user(u1, "ProjectOwner");
    let phone_select: Map<String, Value> = serde_json::from_value(json!({ "phone": true }))?;

    // A5-T1-01 (a): Pinned owner read omitting `userId` returns caller's phone intact.
    let pinned_query: Map<String, Value> =
        serde_json::from_value(json!({ "projectId": PROJECT, "userId": u1 }))?;
    for props in [&member_props, &owner_props] {
        let res = service
            .find_by(
                user_sms,
                pinned_query.clone(),
                Some(&phone_select),
                None,
                0,
                10,
                props,
                false,
            )
            .await?;
        assert_eq!(res.rows.len(), 1);
        assert_eq!(res.rows[0].get("phone"), Some(&json!("+15550001111")));
        assert!(res.rows[0].get("userId").is_none());
    }

    // A5-T1-01 (b): Cross-user read of UserSMS.phone and unpinned read of UserNotificationRule ->
    // userSms.phone by ProjectOwner both fail with 403.
    let cross_user_query: Map<String, Value> =
        serde_json::from_value(json!({ "projectId": PROJECT, "userId": u2 }))?;
    let cross_user_err = service
        .find_by(
            user_sms,
            cross_user_query,
            Some(&phone_select),
            None,
            0,
            10,
            &owner_props,
            false,
        )
        .await
        .err()
        .ok_or("cross-user select of UserSMS.phone must return NotAuthorized")?;
    assert!(matches!(cross_user_err, DbError::NotAuthorized(_)));

    let notif_rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let unpinned_rel_query: Map<String, Value> =
        serde_json::from_value(json!({ "projectId": PROJECT }))?;
    let rel_phone_select: Map<String, Value> =
        serde_json::from_value(json!({ "userSms": { "phone": true } }))?;
    let unpinned_rel_err = service
        .find_by(
            notif_rule,
            unpinned_rel_query,
            Some(&rel_phone_select),
            None,
            0,
            10,
            &owner_props,
            false,
        )
        .await
        .err()
        .ok_or("unpinned select of UserSMS.phone through relation must return NotAuthorized")?;
    assert!(matches!(unpinned_rel_err, DbError::NotAuthorized(_)));

    // A5-T1-08: JSONB customFields queries against live PostgreSQL.
    let svc_rows: &[(&str, &str, Option<Value>)] = &[
        (
            "dddddddd-1111-4111-8111-111111111111",
            "svc-nine",
            Some(json!({ "score": "9", "tier": "free", "tags": ["a"] })),
        ),
        (
            "dddddddd-2222-4222-8222-222222222222",
            "svc-ten",
            Some(json!({ "score": "10", "tier": "pro", "tags": ["b"] })),
        ),
        (
            "dddddddd-3333-4333-8333-333333333333",
            "svc-twenty-five",
            Some(json!({ "score": "25", "tier": null, "tags": [] })),
        ),
        (
            "dddddddd-4444-4444-8444-444444444444",
            "svc-non-numeric",
            Some(json!({ "score": "not-a-number", "tier": "enterprise" })),
        ),
        ("dddddddd-5555-4555-8555-555555555555", "svc-null-cf", None),
    ];
    for (id, name, cf) in svc_rows {
        sqlx::query(
            "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug, \"customFields\") \
             VALUES ($1::uuid, 1, $2::uuid, $3, $3, $4)",
        )
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .bind(cf)
        .execute(&pool)
        .await?;
    }

    let svc_table = find_table("Service").ok_or("Service")?;
    let name_select: Map<String, Value> = serde_json::from_value(json!({ "name": true }))?;
    let root = InteractionProps::root();

    let run_names = |query: Value| {
        let service = service.clone();
        let name_select = name_select.clone();
        let root = root.clone();
        async move {
            let q: Map<String, Value> = serde_json::from_value(query)?;
            let found = service
                .find_by(svc_table, q, Some(&name_select), None, 0, 20, &root, false)
                .await?;
            let mut names: Vec<String> = found
                .rows
                .into_iter()
                .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_string))
                .collect();
            names.sort();
            Ok::<Vec<String>, Box<dyn std::error::Error>>(names)
        }
    };

    // 1. Numeric string `"10"` with mixed non-numeric rows: no 22P02, numeric order ("25" > 10, "9" < 10).
    let gt_10 = run_names(json!({
        "projectId": PROJECT,
        "customFields": { "score": { "_type": "GreaterThan", "value": "10" } }
    }))
    .await?;
    assert_eq!(gt_10, vec!["svc-twenty-five"]);

    let gte_10 = run_names(json!({
        "projectId": PROJECT,
        "customFields": { "score": { "_type": "GreaterThanOrEqual", "value": "10" } }
    }))
    .await?;
    assert_eq!(gte_10, vec!["svc-ten", "svc-twenty-five"]);

    // 2. NotEqual on JSONB keeps JSON `null` (`{"tier": null}`), missing key, and NULL customFields.
    let ne_free = run_names(json!({
        "projectId": PROJECT,
        "customFields": { "tier": { "_type": "NotEqual", "value": "free" } }
    }))
    .await?;
    assert_eq!(
        ne_free,
        vec![
            "svc-non-numeric",
            "svc-null-cf",
            "svc-ten",
            "svc-twenty-five"
        ]
    );

    // 3. Empty `Includes([])` drops the constraint (`TRUE`) and returns all 5 rows.
    let empty_inc = run_names(json!({
        "projectId": PROJECT,
        "customFields": { "tags": { "_type": "Includes", "value": [] } }
    }))
    .await?;
    assert_eq!(empty_inc.len(), 5);

    Ok(())
}
