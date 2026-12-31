//! Setting up the instance's backups, as the Admin Dashboard's form sends it (#16861).

use super::support::{refusal, TestResult, World};
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Value};
use uuid::Uuid;

const SETTING: &str = "BackupSetting";
const SAS: &str = "sv=2022-11-02&ss=b&srt=co&sp=racwdl&sig=abc123%2Fdef%3D";

fn master_admin(world: &World) -> InteractionProps {
    InteractionProps::master_admin(Some(world.owner.to_string()))
}

/// What the form sends to set up backups to a container of Azure's US government cloud.
fn typed() -> Value {
    json!({
        "destinationType": "azure-blob-storage",
        "destinationProvider": "azure-blob-storage",
        "config": {
            "accountName": "acmebackups",
            "container": "oneuptime-backups",
            "authentication": "sas",
            "cloud": "usgov",
        },
        "secrets": json!({ "sasToken": SAS }).to_string(),
        "frequency": "every-6-hours",
        "timeOfDay": "03:00",
        "dayOfWeek": 0,
        "retentionInDays": 30,
        "includesClickhouse": true,
        "isDrillEnabled": false,
        "isEnabled": true,
    })
}

/// The credentials the settings are stored with.
async fn stored_secrets(world: &World, setting: Uuid) -> TestResult<Value> {
    let columns = |columns: Value| columns.as_object().cloned().unwrap_or_default();
    let found = world
        .svc
        .find_by(
            find_table(SETTING).ok_or("no settings of backups")?,
            columns(json!({ "_id": setting })),
            Some(&columns(json!({ "secrets": true }))),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let secrets = found.rows.first().and_then(|row| row.get("secrets"));
    let secrets = secrets.and_then(Value::as_str).unwrap_or("null");
    Ok(serde_json::from_str(secrets)?)
}

/// When the next backup and the next drill run.
async fn next_runs(world: &World, setting: Uuid) -> TestResult<[Option<DateTime<Utc>>; 2]> {
    let next = sqlx::query_as(
        r#"SELECT "nextBackupAt", "nextDrillAt" FROM "BackupSetting" WHERE "_id" = $1"#,
    )
    .bind(setting)
    .fetch_one(&world.pool)
    .await?;
    let (backup, drill) = next;
    Ok([backup, drill])
}

#[tokio::test]
async fn backups_go_where_the_form_says_at_the_hours_it_says() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let admin = master_admin(&world);
    let given = world.create(SETTING, typed(), &world.as_owner()).await;
    assert!(matches!(given, Err(DbError::NotAuthorized(_))), "{given:?}");

    let setting = world.create(SETTING, typed(), &admin).await?;
    let stored = world.row(SETTING, setting).await?;
    assert_eq!(stored["config"], typed()["config"]);
    assert_eq!(stored["timeOfDay"], "03:00");
    assert_eq!(
        stored_secrets(&world, setting).await?,
        json!({ "sasToken": SAS })
    );
    // 03:00, 09:00, 15:00 and 21:00.
    let [next, drill] = next_runs(&world, setting).await?;
    let next = next.ok_or("no backup is due")?;
    assert_eq!((next.hour() % 6, next.minute()), (3, 0), "{next}");
    assert!(next > Utc::now() && next <= Utc::now() + Duration::hours(6));
    assert_eq!(drill, None);

    assert_eq!(
        refusal(world.create(SETTING, typed(), &admin).await),
        "Backups are already set up. Edit the backup settings instead."
    );
    Ok(())
}

#[tokio::test]
async fn settings_an_earlier_version_stored_can_be_edited() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let admin = master_admin(&world);
    let mut earlier = typed();
    earlier["config"]["authentication"] = json!("sas-token");
    earlier["config"]["cloud"] = json!("us-government");
    let setting = world.insert(SETTING, earlier).await?;

    let new_token = "sv=2022-11-02&sig=another";
    let pasted = json!({ "secrets": json!({ "sasToken": new_token }).to_string() });
    world.update(SETTING, &[setting], pasted, &admin).await?;
    let stored = world.row(SETTING, setting).await?;
    assert_eq!(stored["config"], typed()["config"]);
    assert_eq!(
        stored_secrets(&world, setting).await?,
        json!({ "sasToken": new_token })
    );

    // Another storage starts from no credentials, and a blank one keeps what is stored.
    let to_minio = |secret: Value| {
        json!({
            "destinationType": "s3-compatible",
            "destinationProvider": "minio",
            "config": { "endpoint": "http://10.0.0.50:9000", "bucket": "backups",
                        "accessKeyId": "minio-admin" },
            "secrets": secret,
        })
    };
    let given = world
        .update(SETTING, &[setting], to_minio(json!({})), &admin)
        .await;
    assert_eq!(
        refusal(given),
        "Secret access key is required for S3-compatible storage."
    );
    for secret in ["minio-secret", ""] {
        let data = to_minio(json!({ "secretAccessKey": secret }));
        world.update(SETTING, &[setting], data, &admin).await?;
        assert_eq!(
            stored_secrets(&world, setting).await?,
            json!({ "secretAccessKey": "minio-secret" })
        );
    }

    let mut elsewhere = to_minio(json!({}));
    elsewhere["config"]["endpoint"] = json!("http://10.0.0.51:9000");
    assert_eq!(
        refusal(world.update(SETTING, &[setting], elsewhere, &admin).await),
        "Enter the secret access key again: a saved secret access key is only sent to the address it was entered for."
    );

    // An address OneUptime never connects to, and one that leads nowhere.
    for (endpoint, said) in [
        (
            "http://169.254.169.254/latest",
            "Backup destination endpoint host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
        ),
        (
            "http://127.0.0.1:9000",
            "Backup destination endpoint host 127.0.0.1 is not allowed: loopback address.",
        ),
        (
            "http://localhost:9000",
            "Backup destination endpoint host localhost is not allowed: forbidden host 'localhost'.",
        ),
        (
            "http://minio.invalid:9000",
            "Could not resolve backup destination endpoint host minio.invalid: ",
        ),
    ] {
        let mut data = to_minio(json!({ "secretAccessKey": "minio-secret" }));
        data["config"]["endpoint"] = json!(endpoint);
        let refused = refusal(world.update(SETTING, &[setting], data, &admin).await);
        assert!(refused.starts_with(said), "{refused}");
    }
    let stored = world.row(SETTING, setting).await?;
    assert_eq!(stored["config"]["endpoint"], "http://10.0.0.50:9000");
    Ok(())
}

#[tokio::test]
async fn only_a_change_of_the_schedule_moves_the_next_backup() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let admin = master_admin(&world);
    let setting = world.create(SETTING, typed(), &admin).await?;
    // A backup that is due, which the scheduler has not started yet.
    let due: DateTime<Utc> = "2026-10-24T03:00:00Z".parse()?;
    let is_due = || async {
        sqlx::query(r#"UPDATE "BackupSetting" SET "nextBackupAt" = $1, "nextDrillAt" = $1"#)
            .bind(due)
            .execute(&world.pool)
            .await
    };
    is_due().await?;
    for change in [
        json!({ "isEnabled": false }),
        json!({ "includesClickhouse": false }),
        json!({ "isDrillEnabled": true }),
        json!({ "retentionInDays": 7 }),
        json!({ "config": { "accountName": "acmebackups", "container": "other",
                            "authentication": "sas", "cloud": "usgov" } }),
    ] {
        let said = change.to_string();
        world.update(SETTING, &[setting], change, &admin).await?;
        let next = next_runs(&world, setting).await?;
        assert_eq!(next, [Some(due), Some(due)], "{said}");
    }

    for (change, hour) in [
        (json!({ "isEnabled": true }), 3),
        (json!({ "timeOfDay": "1:30" }), 1),
        (json!({ "frequency": "every-12-hours" }), 1),
        (json!({ "dayOfWeek": 2, "frequency": "weekly" }), 1),
    ] {
        is_due().await?;
        let said = change.to_string();
        world.update(SETTING, &[setting], change, &admin).await?;
        let [backup, drill] = next_runs(&world, setting).await?;
        let backup = backup.ok_or("no backup is due")?;
        assert!(backup > Utc::now(), "{said}: {backup}");
        assert_eq!(backup.hour() % 6, hour, "{said}: {backup}");
        assert_eq!(drill, None, "{said}");
    }
    let stored = world.row(SETTING, setting).await?;
    assert_eq!(stored["timeOfDay"], "01:30");
    assert_eq!(stored["retentionInDays"], 7);

    for (change, said) in [
        (
            json!({ "timeOfDay": "24:00" }),
            "Time must be a time of day as HH:MM, from 00:00 to 23:59 (UTC).",
        ),
        (
            json!({ "retentionInDays": 0 }),
            "Keep backups for must be a whole number of days from 1 to 3650.",
        ),
        (
            json!({ "nextBackupAt": due }),
            "When the next backup runs and when admins were last told of a failure are written by OneUptime.",
        ),
    ] {
        let given = world.update(SETTING, &[setting], change, &admin).await;
        assert_eq!(refusal(given), said);
    }
    Ok(())
}
