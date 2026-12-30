//! A backup, start to end, as `Backup:RunBackups` makes it (`BackupRunner.ts`): what it writes
//! to the storage and to its row, how it fails without leaving anything behind, which old
//! backups it deletes, and who is told.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use backups::{add_master_admin, add_project, Installation, Run, TestResult, TELEMETRY};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_clickhouse::status;
use object_storage::Refusal;
use ou_ee::governance::BrandingSettings;
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn all(status: &str, keys: &[&str]) -> Vec<(String, String)> {
    keys.iter()
        .map(|key| (key.to_string(), status.to_string()))
        .collect()
}

#[tokio::test]
async fn a_backup_holds_postgresql_clickhouse_and_a_manifest_that_says_so() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    add_project(&pool, "Shop").await?;
    add_project(&pool, "Website").await?;

    let run = acme.back_up(true).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(
        run.steps(),
        all(
            "succeeded",
            &[
                "check-destination",
                "back-up-postgres",
                "back-up-clickhouse",
                "verify-backup",
                "delete-old-backups"
            ]
        )
    );
    assert_eq!(
        run.says("delete-old-backups"),
        "No backup was older than the retention."
    );
    let name = run.name.clone().ok_or("a name")?;
    assert!(name.ends_with(&run.id.simple().to_string()[..8]), "{name}");
    let folder = format!("oneuptime/{name}/");
    assert_eq!(
        run.location.as_deref(),
        Some(format!("s3://backups-bucket/{folder}").as_str())
    );
    assert_eq!(run.destination_type.as_deref(), Some("s3-compatible"));
    assert!(run.destination_fingerprint.is_some() && run.error.is_none());
    let size = postgres_tools::DUMP.len() as i64;
    assert_eq!(run.postgres_size_in_bytes, Some(size));
    // As it is stored there: ClickHouse's own record and its data.
    assert_eq!(run.clickhouse_size_in_bytes, Some(18));

    // At the destination: the dump, ClickHouse's files and the manifest, which names them.
    assert_eq!(
        acme.storage.keys(),
        vec![
            format!("{folder}clickhouse/.backup"),
            format!("{folder}clickhouse/data/1.bin"),
            format!("{folder}manifest.json"),
            format!("{folder}postgres.dump"),
        ]
    );
    let dump = acme.storage.read(&format!("{folder}postgres.dump"));
    assert_eq!(dump.as_deref(), Some(postgres_tools::DUMP.as_bytes()));
    let manifest = acme.storage.read(&format!("{folder}manifest.json"));
    let manifest: Value = serde_json::from_slice(&manifest.ok_or("a manifest")?)?;
    assert_eq!(Some(&manifest), run.manifest.as_ref());
    for (key, value) in [
        ("schemaVersion", json!(1)),
        ("backupId", json!(run.id)),
        ("name", json!(name)),
        ("trigger", json!("manual")),
        ("oneuptimeVersion", json!(env!("CARGO_PKG_VERSION"))),
    ] {
        assert_eq!(manifest[key], value, "{key}");
    }
    let postgres = &manifest["postgres"];
    assert_eq!(postgres["file"], json!("postgres.dump"));
    assert_eq!(postgres["format"], json!("pg_dump-custom"));
    assert_eq!(postgres["sizeInBytes"], json!(size));
    assert_eq!(
        postgres["database"],
        json!(postgres_tools::database_of(&pool))
    );
    assert_eq!(postgres["toolVersion"], json!("18.1"));
    assert!(postgres["lastMigration"]
        .as_str()
        .is_some_and(|name| !name.is_empty()));
    assert_eq!(postgres["counts"]["projects"], json!(2));
    assert_eq!(postgres["counts"]["users"], json!(1));
    assert_eq!(postgres["counts"]["monitors"], json!(0));
    let clickhouse = &manifest["clickhouse"];
    assert_eq!(clickhouse["folder"], json!("clickhouse/"));
    assert_eq!(clickhouse["database"], json!(TELEMETRY));
    assert_eq!(clickhouse["serverVersion"], json!("26.7.1"));
    assert_eq!(clickhouse["sizeInBytes"], json!(18));
    assert_eq!(clickhouse["fileCount"], json!(2));
    // What was encrypted here can be told apart from what another installation encrypted.
    let check = manifest["encryptionCheck"].as_str().ok_or("a check")?;
    assert!(ou_crypto::decrypt_strict(check, "acme's secret").is_some());

    // ClickHouse wrote it itself, on every node, without the addresses and users Security
    // Events keeps apart.
    let statement = acme
        .clickhouse
        .take_statements()
        .into_iter()
        .find(|statement| statement.starts_with("BACKUP"))
        .ok_or("a BACKUP")?;
    assert!(
        statement.starts_with(
            "BACKUP DATABASE `oneuptime` EXCEPT TABLES `SecurityAddressVaultV1Local`, \
             `SecurityAddressVaultV1`, `SecurityUserVaultV1Local`, `SecurityUserVaultV1` ON CLUSTER"
        ),
        "{statement}"
    );
    assert!(
        statement.contains(" ON CLUSTER 'oneuptime' TO S3('"),
        "{statement}"
    );
    assert!(statement.ends_with(" ASYNC"), "{statement}");
    Ok(())
}

#[tokio::test]
async fn a_backup_without_clickhouse_says_so() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let run = acme.back_up(false).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(
        run.says("back-up-clickhouse"),
        "ClickHouse is not in the backups (Settings > Backups)."
    );
    assert!(run
        .manifest
        .is_some_and(|manifest| manifest["clickhouse"].is_null()));
    assert_eq!(acme.storage.keys().len(), 2);

    // One of ClickHouse alone: what a restore of ClickHouse takes first.
    let id = acme.queue_backup(true).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "includesPostgres" = false WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(
        run.says("back-up-postgres"),
        "This backup does not hold PostgreSQL."
    );
    assert!(run
        .manifest
        .is_some_and(|manifest| manifest["postgres"].is_null()));
    Ok(())
}

#[tokio::test]
async fn a_backup_that_fails_leaves_nothing_and_the_master_admins_hear_of_it_twice_a_day(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    add_master_admin(&pool, "second@acme.test").await?;
    let refused = "Code: 499. DB::Exception: Access Denied. (S3_ERROR), Stack trace (when copying this message, always include the lines below):\n\n0. DB::Exception";
    // ClickHouse works on it for a moment, then the storage refuses its key.
    acme.clickhouse.script(vec![
        vec![status("CREATING_BACKUP", "", 1, 500)],
        vec![status("BACKUP_FAILED", refused, 0, 0)],
    ]);
    let run = acme.back_up(true).await?;
    assert_eq!(run.status, "failed");
    assert!(!run.error().contains("Stack trace"), "{}", run.error());
    assert_eq!(
        run.steps(),
        [
            all("succeeded", &["check-destination", "back-up-postgres"]),
            all("failed", &["back-up-clickhouse"]),
            all("skipped", &["verify-backup", "delete-old-backups"]),
        ]
        .concat()
    );
    assert!(run.says("back-up-clickhouse").contains("ClickHouse"));
    // The destination only ever holds whole backups.
    assert!(acme.storage.keys().is_empty());

    let told = acme.mailbox.take();
    // Each master admin once, in whatever order the emails went out.
    let mut to: Vec<&str> = told.iter().map(|sent| sent.to.as_str()).collect();
    to.sort_unstable();
    assert_eq!(to, vec!["admin@acme.test", "second@acme.test"]);
    let email = &told[0];
    assert_eq!(email.template, "BackupFailed.hbs");
    assert_eq!(email.subject, "A backup of your OneUptime instance failed");
    for (key, value) in [
        ("badgeType", "critical"),
        ("badgeText", "Backup failed"),
        ("oneuptimeHost", "oneuptime.acme.test"),
        ("detail1Title", "What: "),
        ("detail1Text", "A backup started from the Admin Dashboard"),
        ("detail2Title", "Why: "),
        ("detail2Text", run.error()),
        ("healthPageButtonText", "Open Backups"),
        (
            "healthPageLink",
            "https://oneuptime.acme.test/admin/settings/backups",
        ),
    ] {
        assert_eq!(email.vars[key], json!(value), "{key}");
    }

    // Failing again, it says nothing new for twelve hours.
    acme.clickhouse.fail(
        "BACKUP",
        1,
        "Code: 210. DB::NetException: Connection refused",
    );
    let again = acme.back_up(true).await?;
    assert_eq!(again.status, "failed");
    assert!(acme.mailbox.take().is_empty());
    sqlx::query(
        r#"UPDATE "BackupSetting" SET "lastFailureNotifiedAt" = NOW() - INTERVAL '13 hours'"#,
    )
    .execute(&pool)
    .await?;
    acme.clickhouse.fail(
        "BACKUP",
        1,
        "Code: 210. DB::NetException: Connection refused",
    );
    acme.back_up(true).await?;
    assert_eq!(acme.mailbox.take().len(), 2);
    // Once one succeeds, the next failure is told at once.
    assert_eq!(acme.back_up(true).await?.status, "succeeded");
    assert_eq!(acme.setting("lastFailureNotifiedAt").await?, Value::Null);
    acme.clickhouse
        .fail("SELECT version()", 1, "Code: 516. Authentication failed");
    acme.back_up(true).await?;
    assert_eq!(acme.mailbox.take().len(), 2);

    // Stored white-label product names must not leak when no white-label license is active
    // (A5-T5-03): both with no license attached and with an unverified trial license, the email
    // continues to name OneUptime.
    acme.store
        .save_branding(&BrandingSettings {
            product_name: Some(" Acme Status ".to_string()),
            ..BrandingSettings::default()
        })
        .await?;
    sqlx::query(r#"UPDATE "BackupSetting" SET "lastFailureNotifiedAt" = NULL"#)
        .execute(&pool)
        .await?;
    acme.store.set_license_provider(Arc::clone(&acme.license));
    acme.clickhouse
        .fail("SELECT version()", 1, "Code: 516. Authentication failed");
    assert_eq!(acme.back_up(true).await?.status, "failed");
    let told_unlicensed = acme.mailbox.take();
    assert_eq!(told_unlicensed.len(), 2);
    assert_eq!(
        told_unlicensed[0].subject,
        "A backup of your OneUptime instance failed"
    );

    // Once a verified white-label license is active, the installation is named as it names
    // itself, and the master admins are told even when the note that they were cannot be written.
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    let now = Utc::now();
    let (_, wl_token) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-backup-wl".to_string(),
            license_key: "backup-wl-key".to_string(),
            company_name: "Acme".to_string(),
            user_limit: Some(50),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    let wl_license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            db_token: Some(wl_token),
            ..LicenseInputs::default()
        })),
        ring,
    ));
    acme.store.set_license_provider(wl_license);
    sqlx::query(r#"UPDATE "BackupSetting" SET "lastFailureNotifiedAt" = NULL"#)
        .execute(&pool)
        .await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_the_note() RETURNS trigger LANGUAGE plpgsql
               AS $$ BEGIN RAISE EXCEPTION 'the note is refused'; END $$;
           CREATE TRIGGER refuse_the_note BEFORE UPDATE ON "BackupSetting" FOR EACH ROW
               WHEN (NEW."lastFailureNotifiedAt" IS DISTINCT FROM OLD."lastFailureNotifiedAt")
               EXECUTE FUNCTION refuse_the_note();"#,
    )
    .execute(&pool)
    .await?;
    acme.clickhouse
        .fail("SELECT version()", 1, "Code: 516. Authentication failed");
    assert_eq!(acme.back_up(true).await?.status, "failed");
    let told = acme.mailbox.take();
    assert_eq!(told.len(), 2);
    assert_eq!(
        told[0].subject,
        "A backup of your Acme Status instance failed"
    );
    assert_eq!(acme.setting("lastFailureNotifiedAt").await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_backup_is_checked_at_the_destination_before_it_is_one() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let answer = |to: &str, status: u16, body: &str| Refusal {
        to: to.to_string(),
        times: 1,
        status,
        headers: Vec::new(),
        body: body.to_string(),
    };
    // Without settings there is nowhere to back up to.
    let run = acme.back_up(true).await?;
    assert_eq!(run.status, "failed");
    assert_eq!(
        run.error(),
        "Backups are not set up. Set a destination in Settings > Backups."
    );

    acme.set_up_backups(true).await?;
    // Something is at its folder already: it is not this backup's to write over, nor to delete.
    acme.storage.take_requests();
    acme.storage.answer(answer(
        "GET ?",
        200,
        "<ListBucketResult><Contents><Key>oneuptime/taken</Key></Contents></ListBucketResult>",
    ));
    let run = acme.back_up(true).await?;
    assert!(
        run.error()
            .starts_with("Something is already at s3://backups-bucket/oneuptime/")
            && run.error().ends_with("Nothing was overwritten."),
        "{}",
        run.error()
    );
    assert!(!acme
        .storage
        .take_requests()
        .iter()
        .any(|request| request.starts_with("DELETE")));

    // The dump is gone, or cut short, once it was written; ClickHouse's own record is not there.
    for (body, status, error) in [
        (
            "",
            404,
            "The PostgreSQL dump is not at the destination after it was written.",
        ),
        (
            "PGDMP",
            200,
            "The PostgreSQL dump at the destination is 5 bytes; 29 were written.",
        ),
    ] {
        acme.storage.answer(answer("HEAD ", status, body));
        let run = acme.back_up(true).await?;
        assert_eq!(run.error(), error);
        assert_eq!(run.says("verify-backup"), error);
        assert!(acme.storage.keys().is_empty());
    }
    // It is there, at its size, but cannot be read back, or is not what was written.
    acme.storage
        .refuse("GET oneuptime/", 1, 403, "AccessDenied");
    let run = acme.back_up(true).await?;
    assert!(
        run.error()
            .contains(" did not let this key read the backup "),
        "{}",
        run.error()
    );
    acme.storage
        .answer(answer("GET oneuptime/", 200, "not what was written"));
    let run = acme.back_up(true).await?;
    assert_eq!(
        run.error(),
        "pg_restore: error: input file does not appear to be a valid archive."
    );
    assert_eq!(format!("{}.", run.says("verify-backup")), run.error());
    assert!(acme.storage.keys().is_empty());
    acme.clickhouse
        .script(vec![vec![status("BACKUP_CREATED", "", 3, 3000)]]);
    let run = acme.back_up(true).await?;
    assert_eq!(
        run.error(),
        "ClickHouse's own record of the backup (.backup) is not at the destination."
    );

    // A failed backup whose files cannot be deleted says why it failed all the same.
    acme.clickhouse.fail("BACKUP", 1, "Code: 1. Nothing");
    acme.storage.refuse("GET ?", 0, 403, "AccessDenied");
    acme.storage.refuse("DELETE ", 1, 403, "AccessDenied");
    let run = acme.back_up(true).await?;
    assert!(run.error().contains("ClickHouse"), "{}", run.error());
    assert_eq!(acme.storage.keys().len(), 1);
    Ok(())
}

/// A backup's row, and its file at the destination, `days` old.
async fn seed_backup(
    acme: &Installation,
    pool: &PgPool,
    days: i64,
    trigger: &str,
    status: &str,
    fingerprint: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let name = format!("{}-{days}", id.simple());
    let started = Utc::now() - ChronoDuration::days(days);
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, name, "startedAt",
               "createdAt", "destinationFingerprint", "destinationType")
           VALUES ($1, 1, 'backup', $2, $3, $4, $5, $5, $6, 's3-compatible')"#,
    )
    .bind(id)
    .bind(trigger)
    .bind(status)
    .bind(&name)
    .bind(started)
    .bind(fingerprint)
    .execute(pool)
    .await?;
    acme.storage
        .write(&format!("oneuptime/{name}/postgres.dump"), "old");
    Ok(id)
}

#[tokio::test]
async fn backups_older_than_the_retention_go_but_never_the_one_an_upgrade_rolls_back_to(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    let here = acme.back_up(false).await?;
    let here = here.destination_fingerprint.ok_or("a fingerprint")?;
    let seed = |days, trigger, status, fingerprint| {
        seed_backup(&acme, &pool, days, trigger, status, fingerprint)
    };
    let old = seed(40, "scheduled", "succeeded", &here).await?;
    let older = seed(50, "scheduled", "succeeded", &here).await?;
    let failed = seed(45, "scheduled", "failed", &here).await?;
    let before_upgrade = seed(60, "before-upgrade", "succeeded", &here).await?;
    let before_an_earlier_one = seed(90, "before-upgrade", "succeeded", &here).await?;
    let elsewhere = seed(70, "scheduled", "succeeded", "another destination").await?;
    let recent = seed(10, "scheduled", "succeeded", &here).await?;
    let read = seed(80, "scheduled", "succeeded", &here).await?;
    // A drill reads it: it goes after the next backup.
    let drill = acme.queue("drill", false, Some(read), None).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "createdAt" = NOW() + INTERVAL '1 hour' WHERE _id = $1"#)
        .bind(drill)
        .execute(&pool)
        .await?;

    let run = acme.back_up(false).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(
        run.says("delete-old-backups"),
        "Deleted 4 backups older than 30 days."
    );
    let left: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT _id FROM "BackupRun" WHERE kind = 'backup'"#)
            .fetch_all(&pool)
            .await?;
    for gone in [old, older, failed, before_an_earlier_one, elsewhere] {
        assert!(!left.contains(&gone));
    }
    for kept in [before_upgrade, recent, read, run.id] {
        assert!(left.contains(&kept));
    }
    // Their files with them - but for one at a destination OneUptime cannot reach any more.
    let holds = |id: Uuid| {
        let id = id.simple().to_string();
        acme.storage.keys().iter().any(|key| key.contains(&id))
    };
    for gone in [old, older, failed, before_an_earlier_one] {
        assert!(!holds(gone));
    }
    assert!(holds(before_upgrade) && holds(recent) && holds(read) && holds(elsewhere));

    // What cannot be deleted now is deleted after the next backup; this one is kept.
    let stubborn = seed(41, "scheduled", "succeeded", &here).await?;
    acme.storage.refuse("DELETE ", 1, 403, "AccessDenied");
    sqlx::query(r#"UPDATE "BackupSetting" SET "retentionInDays" = 1"#)
        .execute(&pool)
        .await?;
    let run = acme.back_up(false).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    let said = run.says("delete-old-backups");
    assert!(
        said.starts_with("Could not delete the backups older than the retention: ")
            && said
                .ends_with("This backup is kept; the old ones are deleted after the next backup."),
        "{said}"
    );
    assert!(holds(stubborn));
    // One more day's, in words.
    let run = acme.back_up(false).await?;
    assert_eq!(
        run.says("delete-old-backups"),
        "Deleted 2 backups older than 1 day."
    );
    let lone = seed(2, "scheduled", "succeeded", &here).await?;
    let run = acme.back_up(false).await?;
    assert_eq!(
        run.says("delete-old-backups"),
        "Deleted 1 backup older than 1 day."
    );
    assert!(!holds(lone));
    Ok(())
}

/// Marks `id` running since `since`, by a worker that stopped.
async fn stopped(pool: &PgPool, id: Uuid, since: DateTime<Utc>) -> TestResult {
    sqlx::query(
        r#"UPDATE "BackupRun"
           SET status = 'running', "startedAt" = $2, "heartbeatAt" = $2,
               steps = '[{"key": "check-destination", "status": "succeeded"},
                         {"key": "back-up-postgres", "status": "running"},
                         {"key": "verify-backup", "status": "pending"}]'
           WHERE _id = $1"#,
    )
    .bind(id)
    .bind(since)
    .execute(pool)
    .await?;
    Ok(())
}

/// How the row of a backup whose worker stopped starts.
const STOPPED: &str = "OneUptime stopped while this backup ran (it may have been restarted).";

/// What such a row says while it may be written still.
fn waits(error: &str) -> bool {
    let start = format!("{STOPPED} What it wrote is deleted once nothing has been added to it for 6 hours: OneUptime looks again after ");
    error.starts_with(&start) && error.contains(" UTC.")
}

/// The hours pass after which OneUptime looks again at what the backup `id` had written.
async fn hours_pass(pool: &PgPool, id: Uuid) -> TestResult {
    let waiting = sqlx::query(
        r#"UPDATE "BackupRun"
           SET "runnerState" = jsonb_set("runnerState", '{leftOver,lookAgainAt}',
                                         to_jsonb('2026-01-01T00:00:00Z'::text))
           WHERE _id = $1 AND "runnerState" -> 'leftOver' IS NOT NULL"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    assert_eq!(waiting.rows_affected(), 1);
    Ok(())
}

#[tokio::test]
async fn a_backup_whose_worker_stopped_is_cleaned_up_after_where_it_wrote() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let long_ago = Utc::now() - ChronoDuration::minutes(10);
    // Stopped before it had a name, with no settings since.
    let nameless = acme.queue_backup(false).await?;
    stopped(&pool, nameless, long_ago).await?;
    acme.tick().await?;
    assert_eq!(
        acme.run(nameless).await?.error(),
        "OneUptime stopped while this backup ran (it may have been restarted). The next backup runs on the schedule."
    );

    acme.set_up_backups(false).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    let here = acme.back_up(false).await?;
    let fingerprint = here
        .destination_fingerprint
        .clone()
        .ok_or("a fingerprint")?;
    let cut_short = seed_backup(&acme, &pool, 0, "manual", "running", &fingerprint).await?;
    let elsewhere = seed_backup(&acme, &pool, 0, "manual", "running", "another").await?;
    for id in [cut_short, elsewhere] {
        stopped(&pool, id, long_ago).await?;
    }
    sqlx::query(r#"UPDATE "BackupRun" SET location = 's3://there' WHERE _id = $1"#)
        .bind(cut_short)
        .execute(&pool)
        .await?;
    acme.tick().await?;
    let run: Run = acme.run(cut_short).await?;
    assert_eq!(run.status, "failed");
    let error = run.error();
    assert!(
        waits(error) && error.ends_with(" The next backup runs on the schedule."),
        "{error}"
    );
    assert_eq!(
        run.steps(),
        [
            all("succeeded", &["check-destination"]),
            all("failed", &["back-up-postgres"]),
            all("skipped", &["verify-backup"]),
        ]
        .concat()
    );
    let holds = |id: Uuid| {
        let id = id.simple().to_string();
        acme.storage.keys().iter().any(|key| key.contains(&id))
    };
    let told = acme.mailbox.take();
    assert_eq!(told.len(), 1, "{told:?}");
    // Nothing goes before the hours have passed, nor is the destination asked until then.
    let state = run.runner_state.ok_or("a state")?;
    let look_again_at = state["leftOver"]["lookAgainAt"].as_str().ok_or("a time")?;
    let wait = DateTime::parse_from_rfc3339(look_again_at)?.to_utc() - Utc::now();
    assert!(wait > ChronoDuration::minutes(359) && wait <= ChronoDuration::hours(6));
    acme.storage.take_requests();
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    assert!(acme.storage.take_requests().is_empty());
    assert!(holds(cut_short) && holds(elsewhere));
    hours_pass(&pool, cut_short).await?;
    acme.tick().await?;
    let run = acme.run(cut_short).await?;
    assert_eq!(
        run.error(),
        format!("{STOPPED} What it had written was deleted.")
    );
    assert_eq!(run.runner_state, Some(json!({})));
    assert!(!holds(cut_short) && holds(elsewhere));
    assert!(acme.mailbox.take().is_empty());

    // Of one that was still writing its first file nothing is there, and nothing is waited for.
    let empty = seed_backup(&acme, &pool, 0, "manual", "running", &fingerprint).await?;
    let gone = seed_backup(&acme, &pool, 0, "manual", "running", &fingerprint).await?;
    let clear = |id: Uuid| {
        acme.storage
            .remove(&format!("oneuptime/{}-0/postgres.dump", id.simple()));
    };
    clear(empty);
    for id in [empty, gone] {
        stopped(&pool, id, long_ago).await?;
    }
    acme.tick().await?;
    assert_eq!(
        acme.run(empty).await?.error(),
        format!("{STOPPED} It had not written anything yet. The next backup runs on the schedule.")
    );
    // Somebody else took away what another had written.
    clear(gone);
    hours_pass(&pool, gone).await?;
    acme.tick().await?;
    assert_eq!(
        acme.run(gone).await?.error(),
        format!("{STOPPED} What it had written is no longer at the destination.")
    );

    // What it wrote cannot be listed yet, and in the end not deleted: its row says so.
    let left = seed_backup(&acme, &pool, 0, "manual", "running", &fingerprint).await?;
    stopped(&pool, left, long_ago).await?;
    acme.storage.refuse("GET ?", 1, 403, "AccessDenied");
    acme.tick().await?;
    let error = acme.run(left).await?.error().to_string();
    assert!(
        error.contains(" Nothing was deleted, and OneUptime asks again every minute. "),
        "{error}"
    );
    acme.tick().await?;
    assert!(waits(acme.run(left).await?.error()));
    hours_pass(&pool, left).await?;
    acme.storage.refuse("DELETE ", 1, 403, "AccessDenied");
    acme.tick().await?;
    let error = acme.run(left).await?.error().to_string();
    assert!(
        error.starts_with("OneUptime stopped while this ran, and cleaning up after it failed: "),
        "{error}"
    );
    // Where it wrote cannot be asked while the settings cannot be read: nothing is deleted.
    sqlx::query(r#"UPDATE "BackupSetting" SET secrets = 'enc:v2:not one'"#)
        .execute(&pool)
        .await?;
    let unreadable = seed_backup(&acme, &pool, 0, "manual", "running", &fingerprint).await?;
    stopped(&pool, unreadable, long_ago).await?;
    acme.tick().await?;
    let error = acme.run(unreadable).await?.error().to_string();
    assert!(
        error.contains(" Nothing was deleted, and OneUptime asks again every minute. "),
        "{error}"
    );
    assert!(holds(unreadable));
    Ok(())
}

/// A backup's manifest is written last. One whose worker stopped after that, or whose row came
/// back from the backup's own data, is the finished backup it is (#18505).
#[tokio::test]
async fn a_finished_backup_that_says_it_is_running_is_kept() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    let made = acme.back_up(true).await?;
    let files = acme.storage.keys();
    assert_eq!(files.len(), 4);
    // Its row as it was while it ran, of a schedule whose backup before it failed.
    sqlx::query(
        r#"UPDATE "BackupRun" SET trigger = 'scheduled', "finishedAt" = NULL, manifest = NULL,
               "postgresSizeInBytes" = NULL, "clickhouseSizeInBytes" = NULL"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "BackupSetting" SET "lastFailureNotifiedAt" = NOW()"#)
        .execute(&pool)
        .await?;
    stopped(&pool, made.id, Utc::now() - ChronoDuration::minutes(10)).await?;

    assert_eq!(
        acme.tick().await?.summary,
        "kept 1 finished backup(s) that said they were running"
    );
    let run = acme.run(made.id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(run.manifest, made.manifest);
    assert_eq!(run.postgres_size_in_bytes, made.postgres_size_in_bytes);
    assert_eq!(run.clickhouse_size_in_bytes, made.clickhouse_size_in_bytes);
    assert!(run.finished_at.is_some());
    // Neither a failure, nor a step that never ends, nor a second backup.
    assert_eq!((run.error, run.steps), (None, None));
    assert!(acme.mailbox.take().is_empty());
    assert_eq!(acme.setting("retryBackupAt").await?, Value::Null);
    assert_eq!(acme.setting("lastFailureNotifiedAt").await?, Value::Null);
    assert_eq!(acme.storage.keys(), files);

    // A manifest this release cannot read is one, too: the backup is finished, and kept.
    let manifest = files.iter().find(|key| key.ends_with("/manifest.json"));
    acme.storage
        .write(manifest.ok_or("a manifest")?, r#"{"schemaVersion": 99}"#);
    stopped(&pool, made.id, Utc::now() - ChronoDuration::minutes(10)).await?;
    acme.tick().await?;
    let run = acme.run(made.id).await?;
    assert_eq!(run.status, "failed");
    assert!(
        run.error().contains("Its manifest is at the destination, so nothing was deleted, but this release cannot read it: The manifest was written by a newer OneUptime (schema 99)."),
        "{}",
        run.error()
    );
    assert_eq!(acme.storage.keys(), files);
    Ok(())
}

/// On a copy of another server's database a backup says it is running that the other server is
/// still making. Its files stay, and once it is finished it is listed.
#[tokio::test]
async fn a_backup_that_is_written_still_is_left_alone_and_listed_once_it_is_finished() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    let made = acme.back_up(false).await?;
    let folder = format!("oneuptime/{}", made.name.as_deref().ok_or("a name")?);
    let manifest_key = format!("{folder}/manifest.json");
    let manifest = acme.storage.read(&manifest_key).ok_or("a manifest")?;
    // As it was when the database was copied.
    acme.storage.remove(&manifest_key);
    stopped(&pool, made.id, Utc::now() - ChronoDuration::minutes(10)).await?;
    let files = acme.storage.keys();
    acme.tick().await?;
    let run = acme.run(made.id).await?;
    assert_eq!(run.status, "failed");
    assert!(waits(run.error()), "{}", run.error());
    assert_eq!(acme.storage.keys(), files);
    assert_eq!(acme.mailbox.take().len(), 1);

    // The other server goes on.
    let more = format!("{folder}/clickhouse/data/LogItemV3.bin");
    acme.storage.write(&more, "logs");
    hours_pass(&pool, made.id).await?;
    acme.tick().await?;
    let run = acme.run(made.id).await?;
    assert_eq!(run.status, "failed");
    let error = run.error();
    assert!(
        error.starts_with(&format!(
            "{STOPPED} More was written since OneUptime last looked: "
        )) && error.contains(" Nothing was deleted, and OneUptime looks again after "),
        "{error}"
    );
    assert_eq!(acme.storage.keys().len(), files.len() + 1);
    // Not before the hours have passed once more.
    assert_eq!(acme.tick().await?.summary, "nothing was due");

    acme.storage.write(&manifest_key, manifest);
    hours_pass(&pool, made.id).await?;
    assert_eq!(
        acme.tick().await?.summary,
        "kept 1 finished backup(s) that said they were running"
    );
    let run = acme.run(made.id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(run.manifest, made.manifest);
    assert_eq!((run.error, run.runner_state), (None, None));
    assert_eq!(acme.storage.keys().len(), files.len() + 2);
    assert!(acme.mailbox.take().is_empty());
    Ok(())
}

/// A destination that does not answer is no reason to delete a backup, which may be a finished
/// one (#18505): it is asked again until it says which.
#[tokio::test]
async fn a_stopped_backup_is_deleted_only_once_its_destination_says_it_was_not_finished(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    add_master_admin(&pool, "admin@acme.test").await?;
    let finished = acme.back_up(false).await?;
    let fingerprint = finished
        .destination_fingerprint
        .clone()
        .ok_or("a fingerprint")?;
    let cut_short = seed_backup(&acme, &pool, 40, "scheduled", "running", &fingerprint).await?;
    // Both older than the retention.
    let long_ago = Utc::now() - ChronoDuration::days(40);
    for id in [finished.id, cut_short] {
        stopped(&pool, id, long_ago).await?;
    }
    let files = acme.storage.keys();
    // Two backups, asked about by two ticks, and by the one that starts the next backup.
    acme.storage
        .refuse("GET oneuptime/", 6, 403, "AccessDenied");
    for _ in 0..2 {
        acme.tick().await?;
    }
    for id in [finished.id, cut_short] {
        let run = acme.run(id).await?;
        assert_eq!(run.status, "failed", "{run:?}");
        let error = run.error();
        assert!(
            error.starts_with("OneUptime stopped while this backup ran (it may have been restarted). Whether it was finished could not be read from the destination: ")
                && error.contains(" Nothing was deleted, and OneUptime asks again every minute. "),
            "{error}"
        );
    }
    assert_eq!(acme.storage.keys(), files);
    // The master admins are told once.
    assert_eq!(acme.mailbox.take().len(), 1);
    // The next backup deletes the ones older than the retention, but neither of these.
    let next = acme.back_up(false).await?;
    assert_eq!(next.status, "succeeded", "{next:?}");
    assert_eq!(
        next.says("delete-old-backups"),
        "No backup was older than the retention."
    );
    let holds = |id: Uuid| {
        let id = id.simple().to_string();
        acme.storage.keys().iter().any(|key| key.contains(&id[..8]))
    };
    assert!(holds(finished.id) && holds(cut_short));

    // It answers: one was finished, and the other was not.
    assert_eq!(
        acme.tick().await?.summary,
        "kept 1 finished backup(s) that said they were running"
    );
    let run = acme.run(finished.id).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!((run.error, run.runner_state), (None, None));
    assert!(waits(acme.run(cut_short).await?.error()) && holds(cut_short));
    // Hours later nothing was added to that one: it goes.
    hours_pass(&pool, cut_short).await?;
    acme.tick().await?;
    let run = acme.run(cut_short).await?;
    assert_eq!(run.status, "failed");
    assert_eq!(
        run.error(),
        format!("{STOPPED} What it had written was deleted.")
    );
    assert!(holds(finished.id) && holds(next.id) && !holds(cut_short));
    // It is settled: nobody is told again, and the destination is asked nothing more.
    assert!(acme.mailbox.take().is_empty());
    acme.storage.take_requests();
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    assert!(acme.storage.take_requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_long_backup_says_how_far_it_is_as_it_goes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    acme.tools.write(
        "pg_dump",
        r#"
[ "$1" = "--version" ] && echo "pg_dump (PostgreSQL) 18.1" && exit 0
printf 'PGDMP half'
sleep 1.5
printf ' and the rest'
"#,
    )?;
    let id = acme.queue_backup(true).await?;
    acme.tick().await?;
    let seen = acme.progress_of(id, "back-up-postgres").await?;
    assert!(
        seen.iter()
            .any(|progress| progress["doneBytes"] == json!(10)
                && progress["totalBytes"]
                    .as_u64()
                    .is_some_and(|total| total > 10)),
        "{seen:?}"
    );
    assert_eq!(acme.run(id).await?.status, "succeeded");
    Ok(())
}

/// A backup stopped while its dump goes up leaves none of it: neither a file, nor the parts of
/// one, which a storage keeps, and charges for, without listing them.
#[tokio::test]
async fn a_backup_cancelled_while_its_dump_goes_up_leaves_no_part_of_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    // Two parts of 16 MiB, and more to come.
    acme.tools.write(
        "pg_dump",
        r#"
[ "$1" = "--version" ] && echo "pg_dump (PostgreSQL) 18.1" && exit 0
head -c 33554433 /dev/zero
exec sleep 60
"#,
    )?;
    let id = acme.queue_backup(false).await?;
    acme.tick().await?;
    while acme.storage.unfinished_uploads() == 0 && acme.scheduler.current_run_id().is_some() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sqlx::query(r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW() WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.scheduler.wait_for_current_run().await;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "cancelled", "{run:?}");
    assert_eq!(
        run.error(),
        "The backup was cancelled. Nothing it wrote was kept."
    );
    assert_eq!(acme.storage.unfinished_uploads(), 0);
    assert!(acme.storage.keys().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_backup_clickhouse_forgets_or_cannot_say_how_it_goes_fails_with_why() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    // ClickHouse restarted while it ran: no replica knows the backup any more.
    acme.clickhouse.script(vec![vec![]]);
    let forgotten = acme.back_up(true).await?;
    assert_eq!(forgotten.status, "failed");
    assert!(
        forgotten
            .says("back-up-clickhouse")
            .starts_with("ClickHouse no longer knows this backup: it may have restarted"),
        "{forgotten:?}"
    );
    // How it goes cannot be asked.
    acme.clickhouse.fail(
        "SELECT status, error",
        1,
        "Code: 210. DB::NetException: Connection refused",
    );
    let unasked = acme.back_up(true).await?;
    assert_eq!(unasked.status, "failed");
    assert!(
        unasked
            .says("back-up-clickhouse")
            .starts_with("Could not ask ClickHouse how the backup is going: "),
        "{unasked:?}"
    );
    assert!(acme.storage.keys().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_backup_whose_row_cannot_be_written_for_a_moment_goes_on_and_writes_it_next() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    // The run's first write of its steps is refused, once.
    sqlx::raw_sql(
        r#"CREATE SEQUENCE refused_writes;
           CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF nextval('refused_writes') = 1 THEN
                   RAISE EXCEPTION 'the row is busy';
               END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_once BEFORE UPDATE ON "BackupRun" FOR EACH ROW
               WHEN (NEW.steps IS DISTINCT FROM OLD.steps) EXECUTE FUNCTION refuse_once();"#,
    )
    .execute(&pool)
    .await?;
    let run = acme.back_up(false).await?;
    assert_eq!(run.status, "succeeded", "{run:?}");
    assert_eq!(
        run.steps(),
        [
            all("succeeded", &["check-destination", "back-up-postgres"]),
            all("skipped", &["back-up-clickhouse"]),
            all("succeeded", &["verify-backup", "delete-old-backups"]),
        ]
        .concat()
    );
    let writes: i64 = sqlx::query_scalar("SELECT last_value FROM refused_writes")
        .fetch_one(&pool)
        .await?;
    assert!(writes > 1, "{writes}");
    Ok(())
}
