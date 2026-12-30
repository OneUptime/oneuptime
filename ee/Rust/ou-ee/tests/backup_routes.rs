//! What the Backups page asks of the server (`/backup/*`, Node's `BackupAPI.ts`), with the rows
//! and the destination each route reads and writes.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/logged.rs"]
mod logged;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use backups::{add_project, destination_at, Fallible, Installation, TestResult, TELEMETRY};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use logged::Logged;
use object_storage::Refusal;
use ou_ee::backup_storage::BackupStorage;
use ou_ee::governance::{build_pg_backup_router, PgGovernanceApiState};
use ou_http_kit::{ProxyConfig, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_security::ClusterKeyAuthorization;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const LICENSE_REQUIRED: &str =
    "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

/// The routes of an installation, asked by a signed-in master admin.
struct Page {
    router: Router,
    ids: Identities,
    store: Arc<ou_ee::pg_governance::PgGovernanceStore>,
}

impl Page {
    fn of(acme: &Installation) -> Self {
        let ids = Identities::new();
        let router = build_pg_backup_router(
            Arc::new(PgGovernanceApiState {
                is_billing_enabled: false,
                license: Arc::clone(&acme.license),
                cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
                store: Arc::clone(&acme.store),
            }),
            ids.auth(),
        );
        Self {
            router,
            ids,
            store: Arc::clone(&acme.store),
        }
    }

    async fn ask(&self, method: &str, route: &str, body: Value) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/backup/{route}"))
            .header(header::CONTENT_TYPE, "application/json");
        let (name, value) = match self.store.cache() {
            Some(cache) => self.ids.confirmed_master_admin(cache).await?,
            None => self.ids.master_admin()?,
        };
        let request = request
            .header(name, value)
            .body(Body::from(body.to_string()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes).unwrap_or_default()))
    }

    async fn post(&self, route: &str, body: Value) -> Fallible<Value> {
        let (status, answer) = self.ask("POST", route, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    /// The sentence a request is refused with.
    async fn refused(&self, route: &str, body: Value) -> Fallible<String> {
        let (status, answer) = self.ask("POST", route, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        Ok(answer["error"].as_str().unwrap_or_default().to_string())
    }
}

#[tokio::test]
async fn only_a_master_admin_asks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let page = Page::of(&acme);
    for (method, route) in [
        ("GET", "overview"),
        ("POST", "test"),
        ("POST", "run-now"),
        ("POST", "restore-preview"),
        ("POST", "restore"),
        ("POST", "cancel"),
        ("POST", "delete"),
        ("POST", "find"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(format!("/backup/{route}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))?;
        let response = page.router.clone().oneshot(request).await?;
        assert!(response.status().is_client_error(), "{route}");
    }
    assert!(acme.runs().await?.is_empty());

    // Destructive backup routes require recent session reauthentication.
    let unconfirmed = page.ids.session_with_id(
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
        true,
    )?;
    for (route, payload) in [
        (
            "restore",
            json!({ "backupRunId": Uuid::new_v4(), "confirmation": "restore" }),
        ),
        ("delete", json!({ "backupRunId": Uuid::new_v4() })),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/backup/{route}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(unconfirmed.0, unconfirmed.1)
            .body(Body::from(payload.to_string()))?;
        let response = page.router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{route}");
        let bytes = response.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["refusalCode"], "reauthentication_required", "{route}");
        assert_eq!(body["reauthenticationPurpose"], "AdminChange", "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn the_overview_says_what_is_backed_up_where_and_when_next() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let page = Page::of(&acme);
    let (status, before) = page.ask("GET", "overview", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["isSetUp"], json!(false));
    assert_eq!(before["nextBackupAt"], Value::Null);
    assert_eq!(before["location"], Value::Null);

    acme.set_up_backups(true).await?;
    let retry: DateTime<Utc> = Utc::now() + ChronoDuration::minutes(10);
    sqlx::query(r#"UPDATE "BackupSetting" SET "retryBackupAt" = $1"#)
        .bind(retry)
        .execute(&pool)
        .await?;
    let (_, overview) = page.ask("GET", "overview", json!({})).await?;
    for (key, value) in [
        ("isSetUp", json!(true)),
        ("isActive", json!(true)),
        ("isAvailable", json!(true)),
        ("location", json!("s3://backups-bucket/oneuptime/")),
        (
            "nextBackupAt",
            json!(retry.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()),
        ),
    ] {
        assert_eq!(overview[key], value, "{key}");
    }
    assert_eq!(
        overview["postgres"]["database"],
        json!(postgres_tools::database_of(&pool))
    );
    assert_eq!(overview["postgres"]["canRestore"], json!(true));
    assert!(overview["postgres"]["sizeInBytes"].as_u64().is_some());
    assert_eq!(
        overview["clickhouse"],
        json!({ "version": "26.7.1", "sizeInBytes": 15000, "database": TELEMETRY })
    );
    assert!(overview["destinationFingerprint"].is_string());

    // What cannot be read is said where it is missing.
    sqlx::query(r#"UPDATE "BackupSetting" SET config = '{}'"#)
        .execute(&pool)
        .await?;
    acme.clickhouse
        .fail("SELECT version()", 1, "Code: 516. Authentication failed");
    let (_, overview) = page.ask("GET", "overview", json!({})).await?;
    assert_eq!(
        overview["destinationError"],
        json!("The backup destination needs its bucket.")
    );
    assert!(overview["clickhouse"]["error"].is_string(), "{overview}");
    Ok(())
}

#[tokio::test]
async fn a_destination_is_tested_before_it_is_saved() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let page = Page::of(&acme);
    let config = destination_at(&acme.storage.endpoint);
    let form = json!({
        "destinationType": "s3-compatible",
        "config": config,
        "secrets": { "secretAccessKey": "s3cret" },
    });
    let tested = page.post("test", form.clone()).await?;
    assert_eq!(tested["isSuccessful"], json!(true), "{tested}");
    let checks = tested["checks"].as_array().cloned().unwrap_or_default();
    let keys: Vec<&str> = checks
        .iter()
        .filter_map(|check| check["key"].as_str())
        .collect();
    assert_eq!(keys, vec!["storage", "postgres", "clickhouse"]);
    let says = |index: usize| {
        checks[index]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert!(says(0).starts_with(
        "OneUptime wrote, read, listed and deleted a test file at s3://backups-bucket/oneuptime/oneuptime-backup-test/"
    ));
    assert!(
        says(1).starts_with("pg_dump 18.1 is ready for PostgreSQL "),
        "{}",
        says(1)
    );
    assert!(says(2).starts_with(
        "ClickHouse wrote a test backup (its tables' definitions, no data) to s3://backups-bucket/"
    ));
    // Nothing of the test is left there, and nothing was saved.
    assert!(acme.storage.keys().is_empty());
    let statements = acme.clickhouse.take_statements();
    assert!(statements
        .iter()
        .any(|sql| sql.starts_with("BACKUP") && sql.contains("structure_only = 1")));

    // ClickHouse left out, and the saved secret kept under the form's other changes.
    acme.set_up_backups(true).await?;
    let id: Uuid = sqlx::query_scalar(r#"SELECT _id FROM "BackupSetting""#)
        .fetch_one(&pool)
        .await?;
    let tested = page
        .post(
            "test",
            json!({ "settingId": id, "includesClickhouse": false, "secrets": { "secretAccessKey": " " } }),
        )
        .await?;
    assert_eq!(tested["checks"].as_array().map(Vec::len), Some(2));
    let tested = page
        .post(
            "test",
            json!({ "settingId": id, "destinationType": "s3-compatible", "includesClickhouse": false }),
        )
        .await?;
    assert_eq!(tested["isSuccessful"], json!(true), "{tested}");
    // Another storage's form has none of this one's credentials.
    let refused = page
        .refused(
            "test",
            json!({ "settingId": id, "destinationType": "azure-blob-storage",
                    "config": { "accountName": "a", "container": "c" } }),
        )
        .await?;
    assert_eq!(refused, "The backup destination needs its SAS token.");

    // What does not work says what to change; ClickHouse is not asked to write where OneUptime
    // itself could not.
    acme.storage.refuse("PUT ", 1, 403, "AccessDenied");
    let tested = page.post("test", form.clone()).await?;
    assert_eq!(tested["isSuccessful"], json!(false));
    assert_eq!(tested["checks"].as_array().map(Vec::len), Some(2));
    assert!(tested["checks"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("Allow it to read, write, list and delete")));
    for (to, body, said) in [
        ("GET oneuptime/", "another file", "is not the one written."),
        ("GET ?", "<ListBucketResult/>", "does not show it."),
    ] {
        acme.storage.answer(Refusal {
            to: to.to_string(),
            times: 1,
            status: 200,
            headers: Vec::new(),
            body: body.to_string(),
        });
        let tested = page.post("test", form.clone()).await?;
        let message = tested["checks"][0]["message"].as_str().unwrap_or_default();
        assert!(message.ends_with(said), "{message}");
    }

    let gone = page
        .refused("test", json!({ "settingId": "not an id" }))
        .await?;
    assert_eq!(gone, "A valid settings ID is required.");
    sqlx::query(r#"DELETE FROM "BackupSetting""#)
        .execute(&pool)
        .await?;
    let gone = page.refused("test", json!({ "settingId": id })).await?;
    assert_eq!(gone, "The backup settings no longer exist.");
    let other = Page::of(&acme.unlicensed().await?);
    let (status, _) = other.ask("POST", "test", form).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    Ok(())
}

#[tokio::test]
async fn back_up_now_queues_one_backup_at_a_time() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let page = Page::of(&acme);
    let not_set_up = "Backups are not set up yet. Choose a destination first.";
    assert_eq!(page.refused("run-now", json!({})).await?, not_set_up);
    assert_eq!(page.refused("find", json!({})).await?, not_set_up);
    acme.set_up_backups(true).await?;
    let queued = page.post("run-now", json!({})).await?;
    let id = Uuid::parse_str(queued["backupRunId"].as_str().unwrap_or_default())?;
    assert_eq!(
        page.refused("run-now", json!({})).await?,
        "A backup or a restore is already queued or running. Wait for it to finish."
    );
    // The worker is asked to start it at once.
    let jobs: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM ou_jobs WHERE payload->>'jobName' = 'Backup:RunBackups'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(jobs, 1);
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(
        (run.trigger.as_str(), run.status.as_str()),
        ("manual", "succeeded")
    );
    assert!(run.clickhouse_size_in_bytes.is_some());
    let other = Page::of(&acme.unlicensed().await?);
    assert_eq!(other.refused("run-now", json!({})).await?, LICENSE_REQUIRED);
    Ok(())
}

/// A backup that no worker can be asked to start at once is queued all the same: the schedule
/// starts it.
#[tokio::test]
async fn a_backup_waits_for_the_schedule_where_the_queue_takes_no_job() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    sqlx::query("DROP TABLE ou_jobs").execute(&pool).await?;
    let (logged, _guard) = Logged::start();
    let queued = Page::of(&acme).post("run-now", json!({})).await?;
    let not_started = logged.with("Backups: could not start the run at once: ");
    assert_eq!(not_started.len(), 1, "{not_started:?}");
    let id = Uuid::parse_str(queued["backupRunId"].as_str().unwrap_or_default())?;
    assert_eq!(acme.run(id).await?.status, "queued");
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(
        (run.trigger.as_str(), run.status.as_str()),
        ("manual", "succeeded")
    );
    Ok(())
}

#[tokio::test]
async fn a_restore_is_previewed_confirmed_and_queued() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;
    add_project(&pool, "Made since").await?;
    // A lapsed license never stands between an installation and its own data.
    let unlicensed = acme.unlicensed().await?;
    let page = Page::of(&unlicensed);
    let of = |id: Uuid| json!({ "backupRunId": id, "includesClickhouse": true });

    let preview = page.post("restore-preview", of(backup.id)).await?;
    assert_eq!(preview["problems"], json!([]), "{preview}");
    assert_eq!(preview["warnings"], json!([]));
    assert_eq!(preview["backup"]["id"], json!(backup.id));
    assert_eq!(
        preview["backup"]["postgres"]["counts"]["projects"],
        json!(1)
    );
    assert_eq!(preview["backup"]["clickhouse"]["sizeInBytes"], json!(18));
    assert_eq!(
        preview["current"]["postgres"]["counts"]["projects"],
        json!(2)
    );
    assert_eq!(
        preview["current"]["clickhouse"]["sizeInBytes"],
        json!(15000)
    );
    let drill = acme.queue("drill", true, Some(backup.id), None).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'failed' WHERE _id = $1"#)
        .bind(drill)
        .execute(&pool)
        .await?;
    for (body, refused) in [
        (json!({}), "A valid backup ID is required."),
        (of(Uuid::new_v4()), "That backup no longer exists."),
        (of(drill), "Only a backup can be restored."),
    ] {
        assert_eq!(page.refused("restore-preview", body).await?, refused);
    }

    let restore = |changes: Value| {
        let mut body = of(backup.id);
        body["confirmation"] = json!(" Restore ");
        if let (Some(body), Some(changes)) = (body.as_object_mut(), changes.as_object()) {
            body.extend(changes.clone());
        }
        body
    };
    for (changes, refused) in [
        (
            json!({ "confirmation": "yes" }),
            "Type restore to confirm the restore.",
        ),
        (
            json!({ "includesPostgres": false, "includesClickhouse": false }),
            "Choose what to restore: PostgreSQL, ClickHouse or both.",
        ),
    ] {
        assert_eq!(page.refused("restore", restore(changes)).await?, refused);
    }

    // Each thing that stands in its way is said, by code too.
    let key = |file: &str| {
        format!(
            "oneuptime/{}/{file}",
            backup.name.clone().unwrap_or_default()
        )
    };
    let manifest = acme
        .storage
        .read(&key("manifest.json"))
        .ok_or("a manifest")?;
    let manifest: Value = serde_json::from_slice(&manifest)?;
    let with = |changes: Value| {
        let mut changed = manifest.clone();
        if let (Some(changed), Some(changes)) = (changed.as_object_mut(), changes.as_object()) {
            changed.extend(changes.clone());
        }
        changed.to_string()
    };
    for (written, code, is_problem) in [
        (
            with(json!({ "schemaVersion": 2 })),
            "manifest-unreadable",
            true,
        ),
        ("not JSON".to_string(), "manifest-unreadable", true),
        ("{}".to_string(), "manifest-unreadable", true),
        (
            with(
                json!({ "postgres": { "file": "f", "format": "f", "sizeInBytes": 1,
                "sha256": "short", "database": "d", "serverVersion": "18", "toolVersion": "18" } }),
            ),
            "manifest-unreadable",
            true,
        ),
        (
            with(json!({ "oneuptimeVersion": "999.0.0" })),
            "newer-version",
            true,
        ),
        (
            with(json!({ "postgres": null, "clickhouse": null })),
            "postgres-missing",
            true,
        ),
        (
            with(json!({ "postgres": null, "clickhouse": null })),
            "clickhouse-missing",
            true,
        ),
        (
            with(json!({ "oneuptimeVersion": "1.0" })),
            "older-version",
            false,
        ),
        (with(json!({ "oneuptimeVersion": "unknown" })), "", false),
        (
            with(json!({ "encryptionCheck": null })),
            "encryption-unknown",
            false,
        ),
        (
            with(json!({ "encryptionCheck": "another's" })),
            "encryption-secret-differs",
            false,
        ),
    ] {
        acme.storage.write(&key("manifest.json"), written);
        let preview = page.post("restore-preview", of(backup.id)).await?;
        let issues = &preview[if is_problem { "problems" } else { "warnings" }];
        let codes: Vec<&str> = issues
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|issue| issue["code"].as_str())
            .collect();
        assert!(
            code.is_empty() && codes.is_empty() || codes.contains(&code),
            "{preview}"
        );
        if is_problem {
            let refused = page.refused("restore", restore(json!({}))).await?;
            assert!(!refused.is_empty());
        }
    }
    let refused = page.refused("restore", restore(json!({}))).await?;
    assert!(
        refused.starts_with("This backup was made with another ENCRYPTION_SECRET.")
            && refused.ends_with("Acknowledge it to restore this backup."),
        "{refused}"
    );

    let queued = page
        .post(
            "restore",
            restore(json!({
                "acknowledgedWarnings": ["encryption-secret-differs", "not one"],
                "takeBackupFirst": false,
            })),
        )
        .await?;
    let id = Uuid::parse_str(queued["backupRunId"].as_str().unwrap_or_default())?;
    let run = acme.run(id).await?;
    assert_eq!(
        (run.kind.as_str(), run.status.as_str()),
        ("restore", "queued")
    );
    assert_eq!(run.restored_backup_run_id, Some(backup.id));
    assert_eq!(
        run.runner_state,
        Some(json!({
            "takeBackupFirst": false,
            "acknowledgedWarnings": ["encryption-secret-differs"],
        }))
    );
    assert_eq!(
        page.refused("restore", restore(json!({}))).await?,
        "A backup or a restore is already queued or running. Wait for it to finish."
    );

    // The backup as it was made here: nothing to acknowledge.
    sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.storage
        .write(&key("manifest.json"), manifest.to_string());
    let queued = page.post("restore", restore(json!({}))).await?;
    let id = Uuid::parse_str(queued["backupRunId"].as_str().unwrap_or_default())?;
    assert_eq!(
        acme.run(id).await?.runner_state,
        Some(json!({ "takeBackupFirst": true }))
    );
    Ok(())
}

#[tokio::test]
async fn what_cannot_be_restored_here_is_previewed_with_why() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let page = Page::of(&acme);
    let backup = acme.back_up(true).await?;
    let key = |file: &str| {
        format!(
            "oneuptime/{}/{file}",
            backup.name.clone().unwrap_or_default()
        )
    };
    let preview = || {
        page.post(
            "restore-preview",
            json!({ "backupRunId": backup.id, "includesClickhouse": true }),
        )
    };
    let says = |preview: &Value, code: &str| {
        preview["problems"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|issue| issue["code"] == json!(code))
            .and_then(|issue| issue["message"].as_str().map(str::to_string))
    };

    acme.storage.write(&key("postgres.dump"), "PGDMP");
    acme.storage.remove(&key("clickhouse/.backup"));
    acme.clickhouse
        .fail("SELECT sum(bytes_on_disk)", 1, "Code: 1. No");
    let found = preview().await?;
    assert_eq!(
        says(&found, "postgres-file-missing").as_deref(),
        Some("The PostgreSQL dump at the destination is 5 bytes, not the 29 the manifest names.")
    );
    assert!(says(&found, "clickhouse-file-missing").is_some());
    assert_eq!(found["current"]["clickhouse"], Value::Null);
    acme.storage.refuse("HEAD ", 1, 403, "AccessDenied");
    let found = preview().await?;
    assert!(
        says(&found, "postgres-file-missing").is_some_and(
            |message| message.starts_with("The PostgreSQL dump could not be looked up: ")
        )
    );
    // pg_restore is older than the backup.
    let manifest = acme
        .storage
        .read(&key("manifest.json"))
        .ok_or("a manifest")?;
    let newer = String::from_utf8(manifest)?
        .replace("\"toolVersion\": \"18.1\"", "\"toolVersion\": \"99.1\"");
    acme.storage.write(&key("manifest.json"), newer);
    assert!(says(&preview().await?, "tools-missing").is_some());

    for (change, code) in [
        (r#"status = 'failed'"#, "not-succeeded"),
        (
            r#"status = 'succeeded', "destinationFingerprint" = 'another'"#,
            "previous-destination",
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "BackupRun" SET {change} WHERE _id = $1"#
        )))
        .bind(backup.id)
        .execute(&pool)
        .await?;
        assert!(says(&preview().await?, code).is_some(), "{code}");
    }
    Ok(())
}

#[tokio::test]
async fn a_run_is_cancelled_until_it_replaces_the_live_data() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let page = Page::of(&acme);
    let cancel = |id: Uuid| json!({ "backupRunId": id });
    let queued = acme.queue_backup(false).await?;
    let answer = page.post("cancel", cancel(queued)).await?;
    assert_eq!(answer, json!({ "isCancelled": true }));
    let run = acme.run(queued).await?;
    assert_eq!(run.status, "cancelled");
    assert_eq!(
        run.error(),
        "Cancelled by a master admin before it started."
    );
    assert_eq!(
        page.refused("cancel", cancel(queued)).await?,
        "It has already finished."
    );
    assert_eq!(
        page.refused("cancel", cancel(Uuid::new_v4())).await?,
        "That backup no longer exists."
    );

    // A worker starts it while the cancel is on its way: it is asked to stop instead.
    let starting = acme.queue_backup(false).await?;
    let mut worker = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "BackupRun" WHERE _id = $1 FOR UPDATE"#)
        .bind(starting)
        .execute(&mut *worker)
        .await?;
    let watcher = pool.clone();
    let start = async move {
        let mut is_waiting = false;
        for _ in 0..500 {
            is_waiting = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                WHERE datname = current_database()
                                  AND wait_event_type = 'Lock' AND query LIKE $1)",
            )
            .bind("%SET status = 'cancelled'%")
            .fetch_one(&watcher)
            .await?;
            if is_waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        sqlx::query(r#"UPDATE "BackupRun" SET status = 'running' WHERE _id = $1"#)
            .bind(starting)
            .execute(&mut *worker)
            .await?;
        worker.commit().await?;
        Ok::<bool, sqlx::Error>(is_waiting)
    };
    let (answer, waited) = tokio::join!(page.post("cancel", cancel(starting)), start);
    assert!(waited?, "the cancel waited for the worker");
    assert_eq!(
        answer?,
        json!({ "isCancelled": false, "isCancelRequested": true })
    );
    let run = acme.run(starting).await?;
    assert_eq!(run.status, "running");
    let requested: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "cancelRequestedAt" FROM "BackupRun" WHERE _id = $1"#)
            .bind(starting)
            .fetch_one(&pool)
            .await?;
    assert!(requested.is_some());
    sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
        .bind(starting)
        .execute(&pool)
        .await?;

    let restore = acme.queue("restore", true, None, None).await?;
    let set = |steps: Value| {
        sqlx::query(r#"UPDATE "BackupRun" SET status = 'running', steps = $2 WHERE _id = $1"#)
            .bind(restore)
            .bind(steps)
            .execute(&pool)
    };
    set(json!([{ "key": "switch-over", "status": "running" }])).await?;
    assert_eq!(
        page.refused("cancel", cancel(restore)).await?,
        "This restore is already replacing the data, and stopping now would leave it half done. It finishes on its own."
    );
    for steps in [
        json!([{ "key": "check-backup", "status": "succeeded" },
               { "key": "restore-postgres", "status": "running" }]),
        json!([{ "key": "check-backup", "status": "succeeded" }]),
    ] {
        set(steps).await?;
        assert_eq!(
            page.post("cancel", cancel(restore)).await?,
            json!({ "isCancelled": false, "isCancelRequested": true })
        );
    }
    let requested: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "cancelRequestedAt" FROM "BackupRun" WHERE _id = $1"#)
            .bind(restore)
            .fetch_one(&pool)
            .await?;
    assert!(requested.is_some());
    Ok(())
}

async fn kinds(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT kind FROM "BackupRun" ORDER BY kind"#)
        .fetch_all(pool)
        .await
}

#[tokio::test]
async fn a_backup_is_deleted_with_its_files_but_not_while_it_is_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let page = Page::of(&acme);
    let delete = |id: Uuid| json!({ "backupRunId": id });
    let backup = acme.back_up(true).await?;
    let drill = acme.queue("drill", true, Some(backup.id), None).await?;
    assert_eq!(
        page.refused("delete", delete(drill)).await?,
        "It is still queued or running. Cancel it first."
    );
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'running' WHERE _id = $1"#)
        .bind(drill)
        .execute(&pool)
        .await?;
    assert_eq!(
        page.refused("delete", delete(backup.id)).await?,
        "A restore or a restore drill is reading this backup right now. Delete it once that is done."
    );
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'failed' WHERE _id = $1"#)
        .bind(drill)
        .execute(&pool)
        .await?;
    // A drill's row has no files of its own.
    assert_eq!(
        page.post("delete", delete(drill)).await?,
        json!({ "deletedFiles": 0 })
    );
    assert_eq!(acme.storage.keys().len(), 4);
    acme.storage.refuse("DELETE ", 1, 403, "AccessDenied");
    let refused = page.refused("delete", delete(backup.id)).await?;
    assert!(
        refused.contains("did not let this key delete the backup"),
        "{refused}"
    );
    assert_eq!(kinds(&pool).await?, vec!["backup"]);
    let left = acme.storage.keys().len();
    assert_eq!(
        page.post("delete", delete(backup.id)).await?,
        json!({ "deletedFiles": left })
    );
    assert!(acme.storage.keys().is_empty() && kinds(&pool).await?.is_empty());

    // One at a previous destination, or once nothing is set up: its row alone.
    let elsewhere = acme.back_up(true).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "destinationFingerprint" = 'another'"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        page.post("delete", delete(elsewhere.id)).await?,
        json!({ "deletedFiles": 0 })
    );
    let last = acme.back_up(true).await?;
    sqlx::query(r#"UPDATE "BackupSetting" SET config = '{}'"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        page.refused("delete", delete(last.id)).await?,
        "The backup destination needs its bucket."
    );
    sqlx::query(r#"DELETE FROM "BackupSetting""#)
        .execute(&pool)
        .await?;
    page.post("delete", delete(last.id)).await?;
    assert!(kinds(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_backups_at_the_destination_are_found_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let page = Page::of(&acme);
    let first = acme.back_up(true).await?;
    let second = acme.back_up(false).await?;
    let found = |added: u32, updated: u32, removed: u32, count: u32| {
        json!({ "found": count, "added": added, "updated": updated, "removed": removed,
                "unreadable": [] })
    };
    // Another installation finds what is there: a new server after an incident. A backup a
    // newer release made names a trigger this one does not know: it was found there.
    let newer = format!(
        "oneuptime/{}/manifest.json",
        second.name.clone().unwrap_or_default()
    );
    let mut manifest: Value =
        serde_json::from_slice(&acme.storage.read(&newer).ok_or("a manifest")?)?;
    manifest["trigger"] = json!("before-migration");
    acme.storage.write(&newer, serde_json::to_vec(&manifest)?);
    sqlx::query(r#"DELETE FROM "BackupRun""#)
        .execute(&pool)
        .await?;
    assert_eq!(page.post("find", json!({})).await?, found(2, 0, 0, 2));
    assert_eq!(acme.run(second.id).await?.trigger, "found-at-destination");
    let again = acme.run(first.id).await?;
    assert_eq!(again.status, "succeeded");
    assert_eq!(again.name, first.name);
    assert_eq!(again.location, first.location);
    assert_eq!(again.postgres_size_in_bytes, first.postgres_size_in_bytes);
    assert_eq!(
        again.clickhouse_size_in_bytes,
        first.clickhouse_size_in_bytes
    );
    assert_eq!(again.manifest, first.manifest);
    assert_eq!(page.post("find", json!({})).await?, found(0, 0, 0, 2));
    // One gone from the destination goes from the list; one it says failed is there after all.
    for file in ["manifest.json", "postgres.dump"] {
        let name = second.name.clone().unwrap_or_default();
        acme.storage.remove(&format!("oneuptime/{name}/{file}"));
    }
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'failed' WHERE _id = $1"#)
        .bind(first.id)
        .execute(&pool)
        .await?;
    assert_eq!(page.post("find", json!({})).await?, found(0, 1, 1, 1));
    // A manifest it cannot read is named, its row left as it is; one deleted meanwhile is none.
    let name = first.name.clone().unwrap_or_default();
    let manifest = format!("oneuptime/{name}/manifest.json");
    acme.storage.write(&manifest, "not JSON");
    let answer = page.post("find", json!({})).await?;
    assert_eq!(answer["unreadable"], json!([name]));
    assert_eq!(answer["removed"], json!(0));
    acme.storage
        .refuse(&format!("GET {manifest}"), 1, 404, "NoSuchKey");
    assert_eq!(page.post("find", json!({})).await?, found(0, 0, 1, 0));
    acme.storage.refuse("GET ?", 1, 403, "AccessDenied");
    assert!(page
        .refused("find", json!({}))
        .await?
        .contains("did not let this key list the backups"));
    sqlx::query(r#"UPDATE "BackupSetting" SET config = '{}'"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        page.refused("find", json!({})).await?,
        "The backup destination needs its bucket."
    );
    Ok(())
}

/// ClickHouse writes its part of a backup as very many files: to find the backups, their folders
/// are listed and each one's manifest is read, whatever else is in them.
#[tokio::test]
async fn the_files_in_the_backups_are_not_listed_to_find_them() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let page = Page::of(&acme);
    let mut manifests = Vec::new();
    for _ in 0..2 {
        let name = acme.back_up(true).await?.name.ok_or("a name")?;
        for file in 0..250 {
            let part = format!("oneuptime/{name}/clickhouse/data/{file}.bin");
            acme.storage.write(&part, "x");
        }
        manifests.push(format!("GET oneuptime/{name}/manifest.json"));
    }
    // Neither a backup being written, nor another folder, is one.
    acme.storage
        .write("oneuptime/20260101T020000Z-abcdef12/postgres.dump", "x");
    acme.storage.write("oneuptime/other/manifest.json", "{}");
    acme.storage.take_requests();
    assert_eq!(
        page.post("find", json!({})).await?,
        json!({ "found": 2, "added": 0, "updated": 0, "removed": 0, "unreadable": [] })
    );
    let requests = acme.storage.take_requests();
    let of = |start: &str| {
        let asked = requests.iter().filter(|request| request.starts_with(start));
        asked.count()
    };
    assert_eq!(of("GET ?"), 1, "{requests:?}");
    assert!(manifests.iter().all(|manifest| of(manifest) == 1));
    assert_eq!(requests.len(), 4, "{requests:?}");
    Ok(())
}

#[tokio::test]
async fn a4_t5_06_backup_test_drops_secrets_on_target_override_and_azure_ignores_endpoint(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let page = Page::of(&acme);
    let id: Uuid = sqlx::query_scalar(r#"SELECT _id FROM "BackupSetting""#)
        .fetch_one(&pool)
        .await?;

    // Same target fields (even with surrounding whitespace) keep stored secret and succeed.
    let mut same_cfg = destination_at(&acme.storage.endpoint);
    if let Some(ep) = same_cfg["endpoint"].as_str().map(ToString::to_string) {
        same_cfg["endpoint"] = json!(format!("  {ep}  "));
    }
    let ok = page
        .post(
            "test",
            json!({
                "settingId": id,
                "destinationType": "s3-compatible",
                "config": same_cfg,
                "includesClickhouse": false,
            }),
        )
        .await?;
    assert_eq!(ok["isSuccessful"], json!(true), "{ok}");

    // Changing ANY target field drops stored decrypted secrets so credentials cannot be exfiltrated!
    let base = destination_at(&acme.storage.endpoint);
    for (field, override_val) in [
        ("endpoint", json!("http://127.0.0.1:9999")),
        ("bucket", json!("attacker-bucket")),
        ("region", json!("eu-west-1")),
        ("folder", json!("other-folder")),
        ("prefix", json!("other-prefix")),
        ("host", json!(12345)),
    ] {
        let mut mutated = base.clone();
        mutated[field] = override_val;
        let refused = page
            .refused(
                "test",
                json!({
                    "settingId": id,
                    "destinationType": "s3-compatible",
                    "config": mutated,
                    "includesClickhouse": false,
                }),
            )
            .await?;
        assert_eq!(
            refused, "The backup destination needs its secret access key.",
            "changing target field `{field}` must drop stored secrets"
        );
    }

    // Production builds (`#[cfg(not(test))]` in ou-ee) ignore `config.endpoint` on Azure Blob Storage
    // and always connect to the official Azure blob host, never an arbitrary endpoint override.
    let attacker_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_clone = Arc::clone(&attacker_hits);
    let attacker_router = Router::new().fallback(move || {
        let hits = Arc::clone(&hits_clone);
        async move {
            hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            StatusCode::OK
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let attacker_addr = listener.local_addr()?;
    let attacker_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, attacker_router).await;
    });

    let azure_cfg = serde_json::Map::from_iter([
        ("accountName".to_string(), json!("nonexistentbackupacct")),
        ("container".to_string(), json!("backups")),
        (
            "endpoint".to_string(),
            json!(format!("http://{attacker_addr}")),
        ),
    ]);
    let azure_secrets =
        serde_json::Map::from_iter([("sasToken".to_string(), json!("sv=2022-11-02&sig=fake"))]);
    let azure = BackupStorage::new(
        "azure-blob-storage",
        &azure_cfg,
        &azure_secrets,
        SsrfPolicy::default(),
        ProxyConfig::default(),
    )?;
    assert_eq!(
        azure.display_location("test/"),
        "https://nonexistentbackupacct.blob.core.windows.net/backups/test/"
    );
    assert_eq!(
        attacker_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "Azure::from_config must ignore config.endpoint in non-test builds"
    );
    attacker_srv.abort();
    Ok(())
}
