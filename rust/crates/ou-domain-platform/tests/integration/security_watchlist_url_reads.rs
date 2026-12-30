//! Watchlists read from an address, imported and read by rules, on the test PostgreSQL, as Node's
//! `SecurityWatchlistUrlImport`, `SecurityWatchlistItemService.importValues`,
//! `SecurityWatchlistReadersQuery` and `SecurityWatchlistAPI` write and answer them:
//!
//! - `SecurityWatchlists:ReadListsFromUrls` makes each due list read from an address what the file
//!   there holds - values it no longer holds leave, new ones join, those it keeps take the file's
//!   note and moment to leave - and a read that fails keeps the list's values and says why;
//! - `POST /security-watchlist/import` adds a file's values to a list the team keeps, or replaces
//!   what it holds, as the person importing;
//! - `POST /security-watchlist/read-now` reads a list at once;
//! - `POST /security-watchlist/readers` names the rules, Security Events monitors and hunts that
//!   read each list, of those the member may read.
use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_watchlists::url_read::{messages, WatchlistUrlReads};
use ou_domain_platform::state::*;
use ou_security_connectors::testing::{timed_out, FakeApi};
use ou_security_connectors::transport::HttpResponse as Answer;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

const KEPT_BY_URL: &str = "This watchlist is read from an address, which keeps its values. To keep values by hand, create a watchlist of your own.";

/// The server's records' service, every table's hooks registered.
fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    service_telling(pool, Arc::default())
}

/// The same service, with the audit log it tells.
fn service_telling(pool: &PgPool, audit: Arc<RecordingAuditEmitter>) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-watchlist-url-reads-test-secret-01".to_string(),
            audit_emitter: Some(audit),
            ..PgServiceConfig::default()
        },
    )))
}

fn deps(pool: &PgPool, service: &Arc<PgService>) -> ExecutorDeps {
    ExecutorDeps::new(
        pool.clone(),
        Arc::clone(service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
}

/// The platform over `pool`, reading addresses through `api`.
fn platform(pool: &PgPool, api: &Arc<FakeApi>) -> TestResult<Arc<PlatformDomainState>> {
    platform_of(pool, api, hooked_service(pool)?)
}

/// The same platform, over `service`.
fn platform_of(
    pool: &PgPool,
    api: &Arc<FakeApi>,
    service: Arc<PgService>,
) -> TestResult<Arc<PlatformDomainState>> {
    let connections = SecurityConnections::new(deps(pool, &service)).with_transport(api.clone());
    Ok(Arc::new(
        PlatformDomainState::with_components(
            PlatformConfig::default(),
            Arc::new(PgPlatformStore::new(
                pool.clone(),
                &PlatformConfig::default(),
            )) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(service)
        .with_security_connections(connections),
    ))
}

/// An address that answers `text` with `status`.
fn file(status: u16, text: &str) -> Answer {
    Answer::new(status, text, BTreeMap::new())
}

/// Addresses that answer as `files` says, by path; any other is not found.
fn addresses(files: Vec<(&'static str, Answer)>) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let path = ou_security_connectors::testing::path_of(request);
        match files.iter().find(|(at, _)| *at == path) {
            Some((_, answer)) if answer.status == 0 => Err(timed_out()),
            Some((_, answer)) => Ok(answer.clone()),
            None => Ok(file(404, "Not Found")),
        }
    })
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Watchlists from addresses', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("watchlist-reads-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A list of `project`; one read from `url` when there is one, due at `due`.
async fn seed_list(
    pool: &PgPool,
    project: Uuid,
    (name, entity_type): (&str, &str),
    url: Option<(&str, &str)>,
    due: Option<DateTime<Utc>>,
) -> TestResult<Uuid> {
    let list = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source",
               "importUrl", "importSchedule", "nextImportAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW())"#,
    )
    .bind(list)
    .bind(project)
    .bind(name)
    .bind(entity_type)
    .bind(if url.is_some() { "URL" } else { "Values" })
    .bind(url.map(|(address, _)| address))
    .bind(url.map(|(_, schedule)| schedule))
    .bind(due)
    .execute(pool)
    .await?;
    Ok(list)
}

/// A value on `list`, with its note.
async fn seed_value(
    pool: &PgPool,
    project: Uuid,
    list: Uuid,
    value: &str,
    note: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "note", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(list)
    .bind(value)
    .bind(note)
    .execute(pool)
    .await?;
    Ok(())
}

/// What `list` holds: each value, its note and when it leaves, by value.
async fn values_of(
    pool: &PgPool,
    list: Uuid,
) -> TestResult<Vec<(String, Option<String>, Option<DateTime<Utc>>)>> {
    let rows = sqlx::query(
        r#"SELECT "value", "note", "expiresAt" FROM "SecurityWatchlistItem"
           WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL ORDER BY lower("value")"#,
    )
    .bind(list)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("value")?,
                row.try_get("note")?,
                row.try_get("expiresAt")?,
            ))
        })
        .collect()
}

/// What the list's page says of its reads.
async fn list_of(pool: &PgPool, list: Uuid) -> TestResult<sqlx::postgres::PgRow> {
    Ok(sqlx::query(
        r#"SELECT "valueCount", "lastImportAt", "lastImportSucceededAt", "lastImportError",
                  "lastImportErrorDetail", "lastImportLinesLeftOut", "nextImportAt"
           FROM "SecurityWatchlist" WHERE "_id" = $1"#,
    )
    .bind(list)
    .fetch_one(pool)
    .await?)
}

async fn ask(
    state: &Arc<PlatformDomainState>,
    (user, project, permissions): (&str, &str, &str),
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(user, project, permissions),
        &body,
    )
    .await
}

#[tokio::test]
async fn a_list_read_from_its_address_becomes_the_file_it_holds() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = hooked_service(&pool)?;
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let list = seed_list(
        &pool,
        project,
        ("hr_users", "User"),
        Some(("https://lists.example.com/users.csv", "Every 6 Hours")),
        Some(now - Duration::minutes(1)),
    )
    .await?;
    seed_value(&pool, project, list, "alice", Some("old note")).await?;
    seed_value(&pool, project, list, "Bob", None).await?;
    seed_value(&pool, project, list, "zed", Some("left")).await?;
    // A list kept by hand, and a list read from an address that is not due, are not read.
    let by_hand = seed_list(
        &pool,
        project,
        ("vip_users", "User"),
        None,
        Some(now - Duration::hours(1)),
    )
    .await?;
    seed_value(&pool, project, by_hand, "vip", None).await?;
    let later = seed_list(
        &pool,
        project,
        ("later_users", "User"),
        Some(("https://lists.example.com/later.csv", "Every Hour")),
        Some(now + Duration::minutes(30)),
    )
    .await?;
    let api = addresses(vec![(
        "/users.csv",
        file(
            200,
            "value,note,expires\nalice,Finance,\nbob,,2099-01-01\ncarol,New hire,\n*,everything,\n",
        ),
    )]);

    let pass = WatchlistUrlReads::new(deps(&pool, &service))
        .with_transport(api.clone())
        .read_due_lists(now, StdDuration::from_secs(60))
        .await?;
    assert_eq!(
        (pass.projects, pass.read, pass.failed, pass.left),
        (1, 1, 0, 0)
    );

    // The file's values, its notes and moments to leave; what it no longer holds has left.
    let held = values_of(&pool, list).await?;
    let names: Vec<(&str, Option<&str>)> = held
        .iter()
        .map(|(value, note, _)| (value.as_str(), note.as_deref()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("alice", Some("Finance")),
            ("Bob", None),
            ("carol", Some("New hire"))
        ]
    );
    let bob_leaves = held
        .iter()
        .find(|(value, _, _)| value == "Bob")
        .and_then(|(_, _, at)| *at);
    assert_eq!(
        bob_leaves.map(|at| at.to_rfc3339()),
        Some("2099-01-01T00:00:00+00:00".to_string())
    );
    let read = list_of(&pool, list).await?;
    assert_eq!(read.try_get::<i32, _>("valueCount")?, 3);
    assert_eq!(read.try_get::<Option<String>, _>("lastImportError")?, None);
    assert_eq!(
        read.try_get::<Option<i32>, _>("lastImportLinesLeftOut")?,
        Some(1)
    );
    assert!(read
        .try_get::<Option<DateTime<Utc>>, _>("lastImportSucceededAt")?
        .is_some());
    let next: Option<DateTime<Utc>> = read.try_get("nextImportAt")?;
    assert!(next.is_some_and(|next| next > now + Duration::hours(5)));

    // The file was asked for as a list file, once; the others were not read.
    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://lists.example.com/users.csv");
    assert_eq!(requests[0].target_label, Some("Watchlist file"));
    assert_eq!(
        requests[0].header_value("Accept"),
        Some("text/csv, text/plain;q=0.9, */*;q=0.5")
    );
    assert_eq!(values_of(&pool, by_hand).await?.len(), 1);
    assert_eq!(
        list_of(&pool, later)
            .await?
            .try_get::<Option<DateTime<Utc>>, _>("lastImportAt")?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_keeps_the_lists_values_and_says_why() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = hooked_service(&pool)?;
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let due = Some(now - Duration::minutes(5));
    let mut lists = Vec::new();
    for (name, path) in [
        ("gone", "/gone.csv"),
        ("page", "/page.csv"),
        ("slow", "/slow.csv"),
        ("hosts", "/hosts.csv"),
    ] {
        let list = seed_list(
            &pool,
            project,
            (name, "IP Address"),
            Some((&format!("https://lists.example.com{path}"), "Every Day")),
            due,
        )
        .await?;
        seed_value(&pool, project, list, "10.0.0.1", Some("kept")).await?;
        lists.push(list);
    }
    let api = addresses(vec![
        (
            "/page.csv",
            file(200, "\n  <!DOCTYPE html><html><body>Sign in</body></html>"),
        ),
        ("/slow.csv", file(0, "")),
        ("/hosts.csv", file(200, "db-1.internal\nweb-1.internal\n")),
    ]);

    let pass = WatchlistUrlReads::new(deps(&pool, &service))
        .with_transport(api)
        .read_due_lists(now, StdDuration::from_secs(60))
        .await?;
    assert_eq!((pass.read, pass.failed), (4, 4));
    let expected = [
        (
            messages::URL_NOT_READ,
            Some("Data source responded with HTTP 404: Not Found"),
        ),
        (messages::URL_FILE_IS_WEB_PAGE, None),
        (
            messages::URL_NOT_READ,
            Some("Could not reach data source: Timeout Error."),
        ),
        (
            messages::URL_FILE_HAS_NO_VALUES,
            Some("Line 1: Enter an IP address, a range such as 10.20.0.0/16, or a pattern with *."),
        ),
    ];
    for (list, (error, detail)) in lists.iter().zip(expected) {
        // Its values are the last good read's.
        let held = values_of(&pool, *list).await?;
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].1.as_deref(), Some("kept"));
        let read = list_of(&pool, *list).await?;
        assert_eq!(
            read.try_get::<Option<String>, _>("lastImportError")?
                .as_deref(),
            Some(error)
        );
        assert_eq!(
            read.try_get::<Option<String>, _>("lastImportErrorDetail")?
                .as_deref(),
            detail
        );
        assert_eq!(
            read.try_get::<Option<DateTime<Utc>>, _>("lastImportSucceededAt")?,
            None
        );
        // Tried again within the hour, though the list is read once a day.
        let next: Option<DateTime<Utc>> = read.try_get("nextImportAt")?;
        assert!(next.is_some_and(|next| next > now && next <= now + Duration::minutes(61)));
    }
    Ok(())
}

#[tokio::test]
async fn values_are_imported_as_the_person_importing_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = addresses(Vec::new());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let state = platform_of(&pool, &api, service_telling(&pool, audit.clone())?)?;
    let project = seed_project(&pool).await?;
    let project_id = project.to_string();
    let list = seed_list(&pool, project, ("vip_users", "User"), None, None).await?;
    seed_value(&pool, project, list, "zoe", None).await?;
    let user = Uuid::new_v4().to_string();
    let admin = (user.as_str(), project_id.as_str(), "SecurityAdmin");
    let path = "/api/security-watchlist/import";

    let added = ask(
        &state,
        admin,
        path,
        json!({
            "securityWatchlistId": list.to_string(),
            "text": "alice, VIP, finance\nbob\nALICE\nzoe\n*\n",
        }),
    )
    .await?;
    assert_eq!(added.status, StatusCode::OK);
    assert_eq!(
        added.json()?,
        json!({
            "added": 2, "removed": 0, "unchanged": 1, "duplicates": 1,
            "problemCount": 1, "valueCount": 3,
            "problems": [{ "line": 5, "value": "*", "message": "A value of only * would match everything." }],
        })
    );
    let held = values_of(&pool, list).await?;
    let names: Vec<(&str, Option<&str>)> = held
        .iter()
        .map(|(value, note, _)| (value.as_str(), note.as_deref()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("alice", Some("VIP, finance")),
            ("bob", None),
            ("zoe", None)
        ]
    );
    let created_by: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "createdByUserId" FROM "SecurityWatchlistItem" WHERE "securityWatchlistId" = $1 AND "value" = 'alice'"#,
    )
    .bind(list)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_by.map(|id| id.to_string()), Some(user.clone()));
    // Each value is in the audit log by its ID, as one added by hand is.
    let imported: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityWatchlistItem"
           WHERE "securityWatchlistId" = $1 AND "value" <> 'zoe' ORDER BY "_id""#,
    )
    .bind(list)
    .fetch_all(&pool)
    .await?;
    let mut told: Vec<String> = Vec::new();
    for event in audit.events() {
        assert_eq!(
            (&event.table_name[..], &event.operation[..]),
            ("SecurityWatchlistItem", "create")
        );
        assert_eq!(event.user_id.as_ref(), Some(&user));
        assert_eq!(event.tenant_id.as_ref(), Some(&project_id));
        told.push(event.record_id);
    }
    told.sort_unstable();
    assert_eq!(
        told,
        imported.iter().map(Uuid::to_string).collect::<Vec<_>>()
    );
    assert_eq!(
        list_of(&pool, list)
            .await?
            .try_get::<i32, _>("valueCount")?,
        3
    );

    // A replace makes the list the import: values it does not hold leave, as the person deletes them.
    let replaced = ask(
        &state,
        admin,
        path,
        json!({ "securityWatchlistId": list.to_string(), "mode": "replace", "text": "bob\ncarol\n" }),
    )
    .await?;
    assert_eq!(
        replaced.json()?,
        json!({
            "added": 1, "removed": 2, "unchanged": 1, "duplicates": 0,
            "problemCount": 0, "valueCount": 2, "problems": [],
        })
    );
    let held: Vec<String> = values_of(&pool, list)
        .await?
        .into_iter()
        .map(|(value, _, _)| value)
        .collect();
    assert_eq!(held, vec!["bob".to_string(), "carol".to_string()]);

    // What the import refuses, in Node's words.
    let refused = |answer: HttpResponse| -> TestResult<(StatusCode, Value)> {
        Ok((answer.status, answer.json()?))
    };
    assert_eq!(
        refused(ask(&state, admin, path, json!({ "text": "x" })).await?)?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Choose the watchlist to import into." })
        )
    );
    assert_eq!(
        refused(
            ask(
                &state,
                admin,
                path,
                json!({ "securityWatchlistId": list.to_string(), "mode": "replace", "text": "# nothing\n" }),
            )
            .await?
        )?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "The import has no values to replace the list with. To empty a list, delete its values." })
        )
    );
    let from_url = seed_list(
        &pool,
        project,
        ("hr_users", "User"),
        Some(("https://lists.example.com/users.csv", "Every Hour")),
        None,
    )
    .await?;
    assert_eq!(
        refused(
            ask(
                &state,
                admin,
                path,
                json!({ "securityWatchlistId": from_url.to_string(), "text": "x" })
            )
            .await?
        )?,
        (StatusCode::BAD_REQUEST, json!({ "error": KEPT_BY_URL }))
    );
    // A list of another project is not found.
    let elsewhere = seed_project(&pool).await?;
    let theirs = seed_list(&pool, elsewhere, ("theirs", "User"), None, None).await?;
    assert_eq!(
        refused(
            ask(
                &state,
                admin,
                path,
                json!({ "securityWatchlistId": theirs.to_string(), "text": "x" })
            )
            .await?
        )?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Watchlist not found." })
        )
    );
    assert!(values_of(&pool, theirs).await?.is_empty());
    // Someone who may only read watchlists adds nothing.
    let viewer = Uuid::new_v4().to_string();
    let answer = ask(
        &state,
        (viewer.as_str(), project_id.as_str(), "SecurityViewer"),
        path,
        json!({ "securityWatchlistId": list.to_string(), "text": "mallory" }),
    )
    .await?;
    assert_eq!(
        answer.json()?["error"],
        "Importing values takes a role that can add values to watchlists."
    );
    assert_eq!(values_of(&pool, list).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn read_now_reads_a_list_at_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = addresses(vec![
        ("/users.csv", file(200, "alice\nbob\n")),
        ("/broken.csv", file(500, "Internal error")),
    ]);
    let state = platform(&pool, &api)?;
    let project = seed_project(&pool).await?;
    let project_id = project.to_string();
    let later = Utc::now() + Duration::hours(3);
    let list = seed_list(
        &pool,
        project,
        ("hr_users", "User"),
        Some(("https://lists.example.com/users.csv", "Every Day")),
        Some(later),
    )
    .await?;
    seed_value(&pool, project, list, "zed", None).await?;
    let user = Uuid::new_v4().to_string();
    let admin = (user.as_str(), project_id.as_str(), "SecurityAdmin");
    let path = "/api/security-watchlist/read-now";

    let read = ask(
        &state,
        admin,
        path,
        json!({ "securityWatchlistId": list.to_string() }),
    )
    .await?;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(
        read.json()?,
        json!({
            "error": null, "errorDetail": null, "added": 2, "removed": 1, "unchanged": 0,
            "problemCount": 0, "valueCount": 2,
        })
    );
    let held: Vec<String> = values_of(&pool, list)
        .await?
        .into_iter()
        .map(|(value, _, _)| value)
        .collect();
    assert_eq!(held, vec!["alice".to_string(), "bob".to_string()]);
    let next: Option<DateTime<Utc>> = list_of(&pool, list).await?.try_get("nextImportAt")?;
    assert!(next.is_some_and(|next| next > Utc::now() + Duration::hours(23)));

    // A read that fails says why, and the list keeps its values.
    let broken = seed_list(
        &pool,
        project,
        ("broken_users", "User"),
        Some(("https://lists.example.com/broken.csv", "Every Day")),
        Some(later),
    )
    .await?;
    seed_value(&pool, project, broken, "kept", None).await?;
    let read = ask(
        &state,
        admin,
        path,
        json!({ "securityWatchlistId": broken.to_string() }),
    )
    .await?;
    assert_eq!(
        read.json()?,
        json!({
            "error": messages::URL_NOT_READ,
            "errorDetail": "Data source responded with HTTP 500: Internal error",
            "added": 0, "removed": 0, "unchanged": 0, "problemCount": 0, "valueCount": 0,
        })
    );
    assert_eq!(values_of(&pool, broken).await?.len(), 1);

    // A list kept by hand is read from no address; someone who may not edit lists reads none.
    let by_hand = seed_list(&pool, project, ("vip_users", "User"), None, None).await?;
    let answer = ask(
        &state,
        admin,
        path,
        json!({ "securityWatchlistId": by_hand.to_string() }),
    )
    .await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Only a watchlist read from an address is read from one." })
        )
    );
    let viewer = Uuid::new_v4().to_string();
    let answer = ask(
        &state,
        (viewer.as_str(), project_id.as_str(), "SecurityViewer"),
        path,
        json!({ "securityWatchlistId": list.to_string() }),
    )
    .await?;
    assert_eq!(
        answer.json()?["error"],
        "Reading a list from its address takes a role that can edit watchlists."
    );
    assert_eq!(api.requests().len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_readers_of_each_list_are_those_the_member_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = addresses(Vec::new());
    let state = platform(&pool, &api)?;
    let project = seed_project(&pool).await?;
    let project_id = project.to_string();
    let rule = Uuid::new_v4();
    for (id, name, yaml) in [
        (
            rule,
            "VIP sign-ins",
            "title: VIP sign-ins\ndetection:\n  a:\n    user|expand: '%vip_users%'\n  b:\n    principalIp|expand: '%bad_ips%'\n  condition: a or b",
        ),
        (
            Uuid::new_v4(),
            "Plain rule",
            "title: Plain\ndetection:\n  s:\n    user: 'root'\n  condition: s",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DetectionRule" (
                   "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
                   "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
                   "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
                   "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, true, false, 5, 'principalIp', 1,
                         true, false, true, true, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(yaml)
        .execute(&pool)
        .await?;
    }
    let status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState",
               "isOfflineState", "priority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Operational', $3, '#22C55E', true, false, 1, 1, 'System', NOW(), NOW())"#,
    )
    .bind(status)
    .bind(project)
    .bind(format!("ms-{}", status.simple()))
    .execute(&pool)
    .await?;
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "monitorSteps", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'VIP failures', $3, 'Security Events', $4, $5, 1, 'System', NOW(), NOW())"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(format!("mon-{}", monitor.simple()))
    .bind(status)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step-1", "securityEventsMonitor": {
                "watchlistFilters": [{ "field": "user", "watchlist": "VIP_Users", "isNotOnList": false }],
            } },
        }] },
    }))
    .execute(&pool)
    .await?;
    let hunt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Hosts hunt', 'host:%watched_hosts%', NOW(), NOW())"#,
    )
    .bind(hunt)
    .bind(project)
    .execute(&pool)
    .await?;
    let path = "/api/security-watchlist/readers";

    let owner = Uuid::new_v4().to_string();
    let answer = ask(
        &state,
        (owner.as_str(), project_id.as_str(), "ProjectOwner"),
        path,
        json!({}),
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let rule_reader =
        json!({ "kind": "Detection Rule", "id": rule.to_string(), "name": "VIP sign-ins" });
    assert_eq!(
        answer.json()?,
        json!({ "lists": [
            { "key": "vip_users", "readers": [
                rule_reader,
                { "kind": "Monitor", "id": monitor.to_string(), "name": "VIP failures" },
            ] },
            { "key": "bad_ips", "readers": [rule_reader] },
            { "key": "watched_hosts", "readers": [
                { "kind": "Hunt", "id": hunt.to_string(), "name": "Hosts hunt" },
            ] },
        ] })
    );

    // A Security Viewer reads no monitors: theirs are left out, as the pages left them out.
    let viewer = Uuid::new_v4().to_string();
    let answer = ask(
        &state,
        (viewer.as_str(), project_id.as_str(), "SecurityViewer"),
        path,
        json!({}),
    )
    .await?;
    assert_eq!(
        answer.json()?,
        json!({ "lists": [
            { "key": "vip_users", "readers": [rule_reader] },
            { "key": "bad_ips", "readers": [rule_reader] },
            { "key": "watched_hosts", "readers": [
                { "kind": "Hunt", "id": hunt.to_string(), "name": "Hosts hunt" },
            ] },
        ] })
    );

    // Someone who may not read the rules is refused: the pages say the readers are not known.
    let monitors_only = Uuid::new_v4().to_string();
    let answer = ask(
        &state,
        (monitors_only.as_str(), project_id.as_str(), "MonitorViewer"),
        path,
        json!({}),
    )
    .await?;
    assert_ne!(answer.status, StatusCode::OK);
    assert!(answer.json()?["error"].is_string());
    Ok(())
}

/// While one project's watchlist URL download is slow, another project whose list falls due
/// mid-run is discovered and read without waiting for the slow project (#21801).
#[tokio::test]
async fn slow_project_watchlist_read_does_not_block_newly_due_project() -> TestResult {
    use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, TransportError};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct SlowWatchlistTransport {
        pool: PgPool,
        fast_list_id: Uuid,
        fast_ran_while_slow_in_flight: Arc<AtomicBool>,
        fast_done: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl ConnectorTransport for SlowWatchlistTransport {
        async fn send(&self, request: HttpRequest) -> Result<Answer, TransportError> {
            if request.url.contains("/slow.csv") {
                let _ = sqlx::query(
                    r#"UPDATE "SecurityWatchlist" SET "nextImportAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#,
                )
                .bind(self.fast_list_id)
                .execute(&self.pool)
                .await;
                let woke =
                    tokio::time::timeout(StdDuration::from_secs(3), self.fast_done.notified())
                        .await
                        .is_ok();
                if woke {
                    self.fast_ran_while_slow_in_flight
                        .store(true, Ordering::SeqCst);
                }
                return Ok(Answer::new(200, "value\n203.0.113.1\n", BTreeMap::new()));
            }
            if request.url.contains("/fast.csv") {
                self.fast_done.notify_one();
                return Ok(Answer::new(200, "value\n198.51.100.2\n", BTreeMap::new()));
            }
            Ok(Answer::new(404, "not found", BTreeMap::new()))
        }
    }

    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = hooked_service(&pool)?;
    let seed_proj = |name: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 1, 'System', NOW(), NOW())"#,
            )
            .bind(id)
            .bind(name)
            .bind(format!("wl-turns-{}", id.simple()))
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let project_slow = seed_proj("Slow WL").await?;
    let project_fast = seed_proj("Fast WL").await?;
    let slow_list_id = Uuid::new_v4();
    let fast_list_id = Uuid::new_v4();

    for (id, pid, name, url, due_offset) in [
        (
            slow_list_id,
            project_slow,
            "slow_list",
            "https://lists.example.com/slow.csv",
            "-1 minute",
        ),
        (
            fast_list_id,
            project_fast,
            "fast_list",
            "https://lists.example.com/fast.csv",
            "+1 hour",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityWatchlist" (
                   "_id", "version", "projectId", "name", "entityType", "source",
                   "importUrl", "importSchedule", "nextImportAt",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, 'IP Address', 'URL', $4, 'Hourly',
                   NOW() + $5::interval, 'System', NOW(), NOW()
               )"#,
        )
        .bind(id)
        .bind(pid)
        .bind(name)
        .bind(url)
        .bind(due_offset)
        .execute(&pool)
        .await?;
    }

    let fast_ran = Arc::new(AtomicBool::new(false));
    let transport = Arc::new(SlowWatchlistTransport {
        pool: pool.clone(),
        fast_list_id,
        fast_ran_while_slow_in_flight: Arc::clone(&fast_ran),
        fast_done: Arc::new(Notify::new()),
    });
    let pass = WatchlistUrlReads::new(deps(&pool, &service))
        .with_transport(transport)
        .read_due_lists_with_look_interval(
            Utc::now(),
            StdDuration::from_secs(30),
            StdDuration::from_millis(50),
        )
        .await?;
    assert!(
        fast_ran.load(Ordering::SeqCst),
        "newly due project's watchlist must be read while the slow project is still downloading"
    );
    assert_eq!(pass.projects, 2);
    assert_eq!((pass.read, pass.failed), (2, 0));
    Ok(())
}
