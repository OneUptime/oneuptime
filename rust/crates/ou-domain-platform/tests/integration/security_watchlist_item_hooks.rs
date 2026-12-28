//! `SecurityWatchlistItem` through `PgService` and its hooks on the test PostgreSQL, as a
//! watchlist's page adds, edits and removes its values: each value one its list holds, once a list
//! whatever the case, within the list's limits, with a note and a moment to leave that fit; a list
//! a feed or an address keeps takes no value by hand, while OneUptime's own reads of an address
//! change and remove its values; and the list's count follows every write. Node's
//! `SecurityWatchlistItemService` is the reference.

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_watchlist::SecurityWatchlistHooks;
use ou_domain_platform::security_data_hooks::security_watchlist_item::{
    messages, SecurityWatchlistItemHooks,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register("SecurityWatchlist", Arc::new(SecurityWatchlistHooks))?;
    hooks.register(
        "SecurityWatchlistItem",
        Arc::new(SecurityWatchlistItemHooks),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-watchlist-item-hooks-test-secret-0123".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn values() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityWatchlistItem")
        .ok_or_else(|| "no SecurityWatchlistItem table".into())
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Watchlist values', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("watchlist-values-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A list of `project`, of what it holds and where its values come from.
async fn seed_list(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    entity_type: &str,
    source: &str,
) -> TestResult<Uuid> {
    let list = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(list)
    .bind(project)
    .bind(name)
    .bind(entity_type)
    .bind(source)
    .execute(pool)
    .await?;
    Ok(list)
}

/// `count` values on `list`, `prefix` and a number each, as a read of its address writes them.
async fn seed_values(
    pool: &PgPool,
    project: Uuid,
    list: Uuid,
    prefix: &str,
    count: i32,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, $2, $3 || n, NOW(), NOW() FROM generate_series(1, $4) AS n"#,
    )
    .bind(project)
    .bind(list)
    .bind(prefix)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// A Security Admin of `project`, signed in.
fn security_admin(project: Uuid) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

/// A value's row as stored: its list, value, note and moment to leave.
type Stored = (
    Uuid,
    String,
    Option<String>,
    Option<chrono::DateTime<chrono::Utc>>,
);

async fn stored(pool: &PgPool, id: Uuid) -> TestResult<Stored> {
    Ok(sqlx::query_as(
        r#"SELECT "securityWatchlistId", "value", "note", "expiresAt" FROM "SecurityWatchlistItem" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// The values `list` holds, as stored, in order.
async fn values_of(pool: &PgPool, list: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "value" FROM "SecurityWatchlistItem" WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL ORDER BY "value""#,
    )
    .bind(list)
    .fetch_all(pool)
    .await?)
}

/// What `list` says it holds (`valueCount`).
async fn value_count(pool: &PgPool, list: Uuid) -> TestResult<i32> {
    Ok(
        sqlx::query_scalar(r#"SELECT "valueCount" FROM "SecurityWatchlist" WHERE "_id" = $1"#)
            .bind(list)
            .fetch_one(pool)
            .await?,
    )
}

fn in_days(days: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::days(days)).to_rfc3339()
}

#[tokio::test]
async fn a_value_is_stored_as_node_stores_it_and_refused_in_its_words_with_nothing_written(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let users = seed_list(&pool, project, "vip_users", "User", "Values").await?;
    let ips = seed_list(&pool, project, "bad_ips", "IP Address", "Values").await?;
    let hashes = seed_list(&pool, project, "bad_files", "File Hash", "Values").await?;
    let followed = seed_list(
        &pool,
        project,
        "feed_ips",
        "IP Address",
        "Threat Intel Feed",
    )
    .await?;
    let from_url = seed_list(&pool, project, "url_ips", "IP Address", "URL").await?;
    let service = service(&pool)?;
    let table = values()?;
    let admin = security_admin(project);
    let create_as = |props: InteractionProps, data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        let service = &service;
        async move { service.create(table, data, &props, Vec::new()).await }
    };
    let create = |data: Value| create_as(admin.clone(), data);

    // A value named by the relation the form sends: trimmed, its note trimmed, under its list's
    // id column, with the moment it leaves the list; the list counts it.
    let leaves = in_days(30);
    let alice = id_of(
        &create(json!({
            "securityWatchlist": { "_id": users.to_string() },
            "value": "  Alice  ",
            "note": "  The CFO  ",
            "expiresAt": leaves,
        }))
        .await?,
    )?;
    let (list, value, note, expires_at) = stored(&pool, alice).await?;
    assert_eq!(
        (list, value.as_str(), note.as_deref()),
        (users, "Alice", Some("The CFO"))
    );
    assert_eq!(
        expires_at.map(|at| at.timestamp()),
        chrono::DateTime::parse_from_rfc3339(&leaves)
            .ok()
            .map(|at| at.timestamp())
    );
    assert_eq!(value_count(&pool, users).await?, 1);
    // A run of wildcards is one; an address list takes addresses, ranges and patterns.
    let pattern = id_of(
        &create(json!({ "securityWatchlistId": users.to_string(), "value": "svc-**-prod" }))
            .await?,
    )?;
    assert_eq!(stored(&pool, pattern).await?.1, "svc-*-prod");
    for address in ["10.0.0.1", "10.20.0.0/16", "192.168.*", "2001:db8::1"] {
        create(json!({ "securityWatchlistId": ips.to_string(), "value": address })).await?;
    }
    create(json!({ "securityWatchlistId": hashes.to_string(), "value": "d41d8cd98f00b204e9800998ecf8427e" }))
        .await?;
    assert_eq!(value_count(&pool, ips).await?, 4);
    assert_eq!(value_count(&pool, users).await?, 2);

    // What a create refuses, in Node's words, stores nothing.
    let on = |list: Uuid, value: Value| json!({ "securityWatchlistId": list.to_string(), "value": value });
    let mut with_note = on(users, json!("carol"));
    with_note["note"] = json!("n".repeat(501));
    let mut passed = on(users, json!("dave"));
    passed["expiresAt"] = json!(in_days(-1));
    let mut not_a_date = on(users, json!("erin"));
    not_a_date["expiresAt"] = json!("next week");
    for (data, words) in [
        (
            json!({ "value": "carol" }),
            messages::CHOOSE_WATCHLIST.to_string(),
        ),
        (
            on(followed, json!("10.0.0.9")),
            messages::KEPT_BY_FEED.to_string(),
        ),
        (
            on(from_url, json!("10.0.0.9")),
            messages::KEPT_BY_URL.to_string(),
        ),
        (
            on(users, json!(" ALICE ")),
            "vip_users already holds ALICE.".to_string(),
        ),
        (on(users, json!("   ")), messages::ENTER_VALUE.to_string()),
        (on(users, json!("**")), messages::LONE_WILDCARD.to_string()),
        (
            on(users, json!("a".repeat(257))),
            messages::VALUE_TOO_LONG.to_string(),
        ),
        (
            on(users, json!("carol\tsmith")),
            messages::VALUE_NOT_ONE_LINE.to_string(),
        ),
        (
            on(ips, json!("server-1")),
            messages::NOT_AN_ADDRESS.to_string(),
        ),
        (
            on(ips, json!("10.0.0.0/33")),
            messages::NOT_AN_ADDRESS.to_string(),
        ),
        (
            on(hashes, json!("not-a-hash")),
            messages::NOT_A_HASH.to_string(),
        ),
        (with_note, messages::NOTE_TOO_LONG.to_string()),
        (passed, messages::EXPIRY_PASSED.to_string()),
        (not_a_date, messages::EXPIRY_NOT_A_DATE.to_string()),
    ] {
        assert_eq!(refusal(create(data.clone()).await), words, "{data}");
    }
    // A list that is not the project's is refused as any record a write names is, before the
    // value is looked at.
    let elsewhere = refusal(create(on(Uuid::new_v4(), json!("carol"))).await);
    assert!(
        elsewhere.contains("references records that are not in this project"),
        "{elsewhere}"
    );
    // Not even OneUptime adds a value by hand to a list an address or a feed keeps: a read of
    // the address writes its values itself.
    assert_eq!(
        refusal(create_as(InteractionProps::root(), on(from_url, json!("10.0.0.9"))).await),
        messages::KEPT_BY_URL
    );
    assert_eq!(values_of(&pool, users).await?, ["Alice", "svc-*-prod"]);
    assert_eq!(values_of(&pool, from_url).await?, Vec::<String>::new());
    assert_eq!(value_count(&pool, users).await?, 2);

    // A list keeps at most 100 ranges, 100 patterns and 5,000 values.
    let ranges = seed_list(&pool, project, "ranges", "IP Address", "Values").await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, $2, '10.' || n || '.0.0/16', NOW(), NOW() FROM generate_series(1, 100) AS n"#,
    )
    .bind(project)
    .bind(ranges)
    .execute(&pool)
    .await?;
    assert_eq!(
        refusal(create(on(ranges, json!("172.16.0.0/12"))).await),
        messages::TOO_MANY_RANGES
    );
    create(on(ranges, json!("172.16.0.1"))).await?;
    let patterns = seed_list(&pool, project, "patterns", "Host", "Values").await?;
    seed_values(&pool, project, patterns, "web-*-", 100).await?;
    assert_eq!(
        refusal(create(on(patterns, json!("db-*"))).await),
        messages::TOO_MANY_PATTERNS
    );
    let full = seed_list(&pool, project, "full", "User", "Values").await?;
    seed_values(&pool, project, full, "user-", 5000).await?;
    assert_eq!(
        refusal(create(on(full, json!("one-more"))).await),
        messages::TOO_MANY_VALUES
    );
    assert_eq!(values_of(&pool, full).await?.len(), 5000);
    assert_eq!(values_of(&pool, ranges).await?.len(), 101);
    assert_eq!(value_count(&pool, ranges).await?, 101);
    Ok(())
}

#[tokio::test]
async fn an_edit_is_checked_as_a_new_value_and_a_list_read_from_an_address_changes_by_its_reads_alone(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let users = seed_list(&pool, project, "vip_users", "User", "Values").await?;
    let from_url = seed_list(&pool, project, "url_ips", "IP Address", "URL").await?;
    let service = service(&pool)?;
    let table = values()?;
    let admin = security_admin(project);
    let root = InteractionProps::root();
    let create = |value: &str| {
        let data = record(json!({
            "projectId": project.to_string(),
            "securityWatchlistId": users.to_string(),
            "value": value,
        }));
        service.create(table, data, &admin, Vec::new())
    };
    let alice = id_of(&create("alice").await?)?;
    let bob = id_of(&create("bob").await?)?;
    let update = |id: Uuid, data: Value, props: &InteractionProps| {
        service.update_by(table, UpdateBy::by_id(id, record(data), props.clone()))
    };

    // A value changed is trimmed; its own value in another case is no clash; a note is trimmed.
    update(
        alice,
        json!({ "value": " Alice ", "note": "  Our CFO " }),
        &admin,
    )
    .await?;
    let (_, value, note, _) = stored(&pool, alice).await?;
    assert_eq!(
        (value.as_str(), note.as_deref()),
        ("Alice", Some("Our CFO"))
    );

    // What an edit refuses changes nothing.
    let mut list_query = Map::new();
    list_query.insert("securityWatchlistId".to_string(), json!(users.to_string()));
    for (id, data, words) in [
        (
            bob,
            json!({ "value": "ALICE" }),
            "vip_users already holds ALICE.".to_string(),
        ),
        (
            bob,
            json!({ "value": "*" }),
            messages::LONE_WILDCARD.to_string(),
        ),
        (
            bob,
            json!({ "value": null }),
            messages::ENTER_VALUE.to_string(),
        ),
        (
            bob,
            json!({ "note": "n".repeat(501) }),
            messages::NOTE_TOO_LONG.to_string(),
        ),
        (
            bob,
            json!({ "expiresAt": in_days(-1) }),
            messages::EXPIRY_PASSED.to_string(),
        ),
    ] {
        assert_eq!(
            refusal(update(id, data.clone(), &admin).await),
            words,
            "{data}"
        );
    }
    assert_eq!(
        refusal(
            service
                .update_by(
                    table,
                    UpdateBy::new(
                        list_query.clone(),
                        record(json!({ "value": "carol" })),
                        admin.clone()
                    ),
                )
                .await
        ),
        messages::ONE_VALUE_AT_A_TIME
    );
    assert_eq!(values_of(&pool, users).await?, ["Alice", "bob"]);
    // A moment to leave may be cleared, and every value given one at once.
    update(bob, json!({ "expiresAt": null }), &admin).await?;
    service
        .update_by(
            table,
            UpdateBy::new(
                list_query,
                record(json!({ "expiresAt": in_days(7) })),
                admin.clone(),
            ),
        )
        .await?;
    assert!(stored(&pool, bob).await?.3.is_some());

    // A list read from an address: a person neither changes nor removes its values ...
    seed_values(&pool, project, from_url, "10.0.0.", 3).await?;
    let read: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityWatchlistItem" WHERE "securityWatchlistId" = $1 AND "value" = '10.0.0.1'"#,
    )
    .bind(from_url)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        refusal(update(read, json!({ "note": "mine" }), &admin).await),
        messages::KEPT_BY_URL
    );
    assert_eq!(
        refusal(
            service
                .delete_by(table, DeleteBy::by_id(read, admin.clone()))
                .await
        ),
        messages::KEPT_BY_URL
    );
    assert_eq!(stored(&pool, read).await?.2, None);
    // ... while OneUptime's reads of the address do, checked as any value is, and the list's
    // count follows.
    assert_eq!(
        refusal(update(read, json!({ "value": "not-an-address" }), &root).await),
        messages::NOT_AN_ADDRESS
    );
    update(read, json!({ "note": "  From the file  " }), &root).await?;
    assert_eq!(
        stored(&pool, read).await?.2.as_deref(),
        Some("From the file")
    );
    service
        .delete_by(table, DeleteBy::by_id(read, root.clone()))
        .await?;
    assert_eq!(values_of(&pool, from_url).await?, ["10.0.0.2", "10.0.0.3"]);
    assert_eq!(value_count(&pool, from_url).await?, 2);

    // A person removes a value of a list kept by hand, and the list counts what is left.
    assert_eq!(value_count(&pool, users).await?, 2);
    service
        .delete_by(table, DeleteBy::by_id(bob, admin.clone()))
        .await?;
    assert_eq!(values_of(&pool, users).await?, ["Alice"]);
    assert_eq!(value_count(&pool, users).await?, 1);
    Ok(())
}
