//! `SecurityWatchlist` through `PgService` and its hooks on the test PostgreSQL, as the
//! watchlist form saves and edits one: each list checked as the form checks it, what it holds and
//! where its values come from kept as the create chose them, at most 200 lists a project, and a
//! list a rule or a hunt reads by its name neither renamed nor deleted. Node's
//! `SecurityWatchlistService` is the reference.

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::security_watchlist::{
    messages, SecurityWatchlistHooks,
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
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-watchlist-hooks-test-secret-0123456".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn lists() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityWatchlist")
        .ok_or_else(|| "no SecurityWatchlist table".into())
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Watchlists', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("watchlists-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_feed(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let feed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" (
               "_id", "version", "projectId", "name", "feedType", "listUrl", "isEnabled",
               "minimumConfidence", "indicatorConfidence", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'list', 'https://lists.example.com/ips.txt', true, 50, 90, 'System', NOW(), NOW())"#,
    )
    .bind(feed)
    .bind(project)
    .bind(format!("Feed {}", feed.simple()))
    .execute(pool)
    .await?;
    Ok(feed)
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message) | DbError::NameTaken { message, .. }) => message,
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

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityWatchlist" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(pool)
            .await?,
    )
}

/// A list as stored: its name, description, address, schedule, feed and whether it is due to be
/// read.
type Stored = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    bool,
);

/// A list's row as read, with when it is next read.
type StoredRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    Option<chrono::DateTime<chrono::Utc>>,
);

async fn stored(pool: &PgPool, id: Uuid) -> TestResult<Stored> {
    let (name, description, url, schedule, feed, next): StoredRow = sqlx::query_as(
        r#"SELECT "name", "description", "importUrl", "importSchedule", "threatIntelFeedId", "nextImportAt"
           FROM "SecurityWatchlist" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((name, description, url, schedule, feed, next.is_some()))
}

#[tokio::test]
async fn a_watchlist_is_saved_as_the_form_checks_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let feed = seed_feed(&pool, project).await?;
    let service = service(&pool)?;
    let table = lists()?;
    let root = InteractionProps::root();
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &root, Vec::new())
    };

    // A list kept by hand: its name and description trimmed, and no address kept.
    let by_hand = id_of(
        &create(json!({
            "name": "  vip_users ",
            "entityType": "User",
            "description": "  The people we watch  ",
            "importUrl": "https://lists.example.com/vips.txt",
            "importSchedule": "Every Day",
        }))
        .await?,
    )?;
    assert_eq!(
        stored(&pool, by_hand).await?,
        (
            "vip_users".to_string(),
            Some("The people we watch".to_string()),
            None,
            None,
            None,
            false
        )
    );
    // A list read from an address: every hour unless it says otherwise, read within a minute.
    let from_url = id_of(
        &create(json!({
            "name": "bad_ips",
            "entityType": "IP Address",
            "source": "URL",
            "importUrl": "  https://lists.example.com/ips.txt ",
        }))
        .await?,
    )?;
    assert_eq!(
        stored(&pool, from_url).await?,
        (
            "bad_ips".to_string(),
            None,
            Some("https://lists.example.com/ips.txt".to_string()),
            Some("Every Hour".to_string()),
            None,
            true
        )
    );
    // A list that follows a feed, named by the relation a form's dropdown sends.
    let follows = id_of(
        &create(json!({
            "name": "feed_ips",
            "entityType": "IP Address",
            "source": "Threat Intel Feed",
            "threatIntelFeed": { "_id": feed.to_string() },
        }))
        .await?,
    )?;
    assert_eq!(stored(&pool, follows).await?.4, Some(feed));

    // What a create refuses, in Node's words, stores nothing.
    let url_list = |url: &str| json!({ "name": "url_list", "entityType": "Domain", "source": "URL", "importUrl": url });
    for (data, words) in [
        (json!({ "entityType": "User" }), messages::ENTER_NAME),
        (
            json!({ "name": "9lives", "entityType": "User" }),
            messages::NAME_CHARACTERS,
        ),
        (
            json!({ "name": "vip users", "entityType": "User" }),
            messages::NAME_CHARACTERS,
        ),
        (
            json!({ "name": "a".repeat(51), "entityType": "User" }),
            messages::NAME_TOO_LONG,
        ),
        (
            json!({ "name": "planets", "entityType": "Planet" }),
            messages::CHOOSE_ENTITY_TYPE,
        ),
        (
            json!({ "name": "long", "entityType": "User", "description": "d".repeat(501) }),
            messages::DESCRIPTION_TOO_LONG,
        ),
        (
            json!({ "name": "elsewhere", "entityType": "User", "source": "Somewhere" }),
            messages::CHOOSE_SOURCE,
        ),
        (
            json!({ "name": "fed_users", "entityType": "User", "source": "Threat Intel Feed", "threatIntelFeedId": feed.to_string() }),
            messages::FEED_KINDS,
        ),
        (
            json!({ "name": "fed_ips", "entityType": "IP Address", "source": "Threat Intel Feed" }),
            messages::CHOOSE_FEED,
        ),
        (url_list(""), messages::ENTER_URL),
        (
            url_list("lists.example.com/d.txt"),
            messages::URL_NOT_AN_ADDRESS,
        ),
        (
            url_list("http://lists.example.com/d.txt"),
            messages::URL_NOT_HTTPS,
        ),
        (
            url_list("https://me:secret@lists.example.com/d.txt"),
            messages::URL_HAS_CREDENTIALS,
        ),
        (
            url_list(&format!("https://lists.example.com/{}", "d".repeat(480))),
            messages::URL_TOO_LONG,
        ),
        (
            json!({ "name": "weekly", "entityType": "Domain", "source": "URL", "importUrl": "https://lists.example.com/d.txt", "importSchedule": "Every Week" }),
            messages::CHOOSE_SCHEDULE,
        ),
    ] {
        assert_eq!(refusal(create(data.clone()).await), words, "{data}");
    }
    assert_eq!(count(&pool, project).await?, 3);

    // A project keeps at most 200 lists.
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, 'list_' || n, 'User', 'System', NOW(), NOW() FROM generate_series(1, 197) AS n"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    assert_eq!(
        refusal(create(json!({ "name": "one_more", "entityType": "User" })).await),
        messages::TOO_MANY
    );
    assert_eq!(count(&pool, project).await?, 200);
    Ok(())
}

#[tokio::test]
async fn an_edit_keeps_the_list_s_source_and_a_name_its_readers_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let feed = seed_feed(&pool, project).await?;
    let service = service(&pool)?;
    let table = lists()?;
    let root = InteractionProps::root();
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &root, Vec::new())
    };
    let by_hand = id_of(&create(json!({ "name": "vip_users", "entityType": "User" })).await?)?;
    let from_url = id_of(
        &create(json!({ "name": "bad_ips", "entityType": "IP Address", "source": "URL", "importUrl": "https://lists.example.com/ips.txt" }))
            .await?,
    )?;
    let follows = id_of(
        &create(json!({ "name": "feed_ips", "entityType": "IP Address", "source": "Threat Intel Feed", "threatIntelFeedId": feed.to_string() }))
            .await?,
    )?;
    let update =
        |id: Uuid, data: Value| service.update_one_by_id(table, id, record(data), None, &root);

    // What an edit refuses changes nothing.
    for (id, data, words) in [
        (by_hand, json!({ "name": " " }), messages::ENTER_NAME),
        (
            by_hand,
            json!({ "name": "vip-users" }),
            messages::NAME_CHARACTERS,
        ),
        (
            by_hand,
            json!({ "importUrl": "https://lists.example.com/vips.txt" }),
            messages::READS_NO_URL,
        ),
        (
            by_hand,
            json!({ "threatIntelFeedId": feed.to_string() }),
            messages::VALUES_FOLLOW_NO_FEED,
        ),
        (
            from_url,
            json!({ "threatIntelFeed": { "_id": feed.to_string() } }),
            messages::URL_FOLLOWS_NO_FEED,
        ),
        (
            from_url,
            json!({ "importSchedule": "Every Week" }),
            messages::CHOOSE_SCHEDULE,
        ),
        (
            from_url,
            json!({ "importUrl": "http://lists.example.com/ips.txt" }),
            messages::URL_NOT_HTTPS,
        ),
        (
            follows,
            json!({ "threatIntelFeedId": null }),
            messages::CHOOSE_FEED,
        ),
    ] {
        assert_eq!(refusal(update(id, data.clone()).await), words, "{data}");
    }
    assert_eq!(stored(&pool, follows).await?.4, Some(feed));

    // A new address is read within a minute.
    sqlx::query(r#"UPDATE "SecurityWatchlist" SET "nextImportAt" = NULL WHERE "_id" = $1"#)
        .bind(from_url)
        .execute(&pool)
        .await?;
    update(
        from_url,
        json!({ "importUrl": " https://lists.example.com/ips-v2.txt " }),
    )
    .await?;
    let (_, _, url, _, _, due) = stored(&pool, from_url).await?;
    assert_eq!(
        (url.as_deref(), due),
        (Some("https://lists.example.com/ips-v2.txt"), true)
    );

    // A name written again in another case is no rename; another list's name is refused.
    update(by_hand, json!({ "name": "VIP_Users" })).await?;
    assert_eq!(stored(&pool, by_hand).await?.0, "VIP_Users");
    assert_eq!(
        refusal(update(by_hand, json!({ "name": "BAD_IPS" })).await),
        "This project already has a watchlist named BAD_IPS."
    );

    // A list a rule and a hunt read by its name keeps it, and stays.
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
               "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), 1, $1, 'VIP sign-ins', $2, true, false, 5, 'principalIp', 1,
                     true, false, true, true, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind("title: VIP sign-ins\ndetection:\n  s:\n    user|expand: '%vip_users%'\n  condition: s")
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'VIP hunt', 'user:%VIP_USERS%', NOW(), NOW())"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    assert_eq!(
        refusal(update(by_hand, json!({ "name": "watched_users" })).await),
        "This watchlist is read by its name in: VIP sign-ins (rule), VIP hunt (hunt). Change the name there first, then rename the list."
    );
    assert_eq!(
        refusal(
            service
                .delete_by(table, DeleteBy::by_id(by_hand, root.clone()))
                .await
        ),
        "VIP_Users is still read by its name in: VIP sign-ins (rule), VIP hunt (hunt). Take it out of them first, then delete the list."
    );
    assert_eq!(stored(&pool, by_hand).await?.0, "VIP_Users");

    // A list nothing reads deletes.
    service
        .delete_by(table, DeleteBy::by_id(from_url, root.clone()))
        .await?;
    assert_eq!(count(&pool, project).await?, 2);
    Ok(())
}
