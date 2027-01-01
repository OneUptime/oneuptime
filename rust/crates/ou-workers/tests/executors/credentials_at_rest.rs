//! `CredentialsAtRest:EncryptInPlace` (Node's `CredentialsAtRest`, #9266), run as the worker
//! runs it, on PostgreSQL: a day after the upgrade every credential a server of the release
//! before stored as written is encrypted where it is, and the webhook addresses it logged are
//! masked. Node's own cases (`CredentialsAtRestPostgres.test.ts`).

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_crypto::{encrypt, read_stored_value, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::encrypted_json::{encrypted_fields, plaintexts_of};
use ou_db_pg::testing::UnreadableRows;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::credentials_at_rest::{
    protected_marker, run, ColumnToEncrypt, CredentialsAtRestOutcome, Kept, GROUPS,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

const JOB: &str = "CredentialsAtRest:EncryptInPlace";
const SECRET: &str = "credentials-at-rest-test-secret";
/// The workflow that emails start.
const WORKFLOW: Uuid = Uuid::from_u128(0x18672);

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Every column the job encrypts.
fn columns() -> Vec<ColumnToEncrypt> {
    GROUPS
        .iter()
        .filter_map(|group| match group.kept {
            Kept::Columns(columns) => Some(columns),
            Kept::WebhookLogs => None,
        })
        .flatten()
        .copied()
        .collect()
}

/// What a column holds as a server of the release before stores it: the credential as written,
/// inside its JSON where the column is one.
fn as_written(target: &ColumnToEncrypt, credential: &str) -> Value {
    match target.column {
        "snmpV3Auth" => {
            json!({ "username": "netops", "authKey": credential, "privKey": format!("{credential}-priv") })
        }
        "snmpConfigs" => json!([
            { "name": "Core", "snmpVersion": "V2c", "snmpPort": 161, "snmpCommunityString": credential },
            { "name": "v3", "snmpV3Username": "netops", "snmpV3AuthKey": format!("{credential}-auth") },
        ]),
        _ => json!(credential),
    }
}

/// The other columns a row of `table` must have, with their values.
fn required(table: &str) -> &'static [(&'static str, &'static str)] {
    const PROJECT: (&str, &str) = ("projectId", "gen_random_uuid()");
    match table {
        // Node's columns of the server's one row are each unique, and a new installation holds
        // that row already: the rows a test adds hold none of the defaults it holds.
        "GlobalConfig" => &[
            ("disableSignup", "NULL"),
            ("isMasterApiKeyEnabled", "NULL"),
            ("disableUserProjectCreation", "NULL"),
        ],
        "ProjectCallSMSConfig" => &[PROJECT, ("name", "'Twilio'"), ("slug", "'twilio'")],
        "StatusPageDomain" => &[
            PROJECT,
            ("domainId", "gen_random_uuid()"),
            ("statusPageId", "gen_random_uuid()"),
            ("subdomain", "'status'"),
            ("fullDomain", "'status.acme.test'"),
            ("cnameVerificationToken", "'t'"),
        ],
        "DashboardDomain" => &[
            PROJECT,
            ("domainId", "gen_random_uuid()"),
            ("dashboardId", "gen_random_uuid()"),
            ("subdomain", "'status'"),
            ("fullDomain", "'status.acme.test'"),
            ("cnameVerificationToken", "'t'"),
        ],
        "FormDomain" => &[
            PROJECT,
            ("domainId", "gen_random_uuid()"),
            ("formId", "gen_random_uuid()"),
            ("subdomain", "'status'"),
            ("fullDomain", "'status.acme.test'"),
            ("cnameVerificationToken", "'t'"),
        ],
        "AcmeCertificate" => &[
            ("domain", "'status.acme.test'"),
            ("certificate", "'-----BEGIN CERTIFICATE-----'"),
            ("issuedAt", "now()"),
            ("expiresAt", "now()"),
        ],
        "ProjectSMTPConfig" => &[
            PROJECT,
            ("name", "'Mail'"),
            ("slug", "'mail'"),
            ("fromEmail", "'a@acme.test'"),
            ("fromName", "'Acme'"),
        ],
        "WorkspaceProjectAuthToken" => &[
            PROJECT,
            ("workspaceType", "'Slack'"),
            ("workspaceProjectId", "'T0'"),
            ("miscData", "'{}'"),
        ],
        "WorkspaceUserAuthToken" => &[
            PROJECT,
            ("workspaceType", "'Slack'"),
            ("workspaceUserId", "'U0'"),
            ("miscData", "'{}'"),
        ],
        "CodeRepository" => &[
            PROJECT,
            ("name", "'backend'"),
            ("slug", "'backend'"),
            ("repositoryHostedAt", "'GitHub'"),
            ("organizationName", "'acme'"),
            ("repositoryName", "'backend'"),
        ],
        "UserWebhook" => &[PROJECT, ("name", "'Bridge'")],
        "UserTotpAuth" => &[("name", "'Authenticator'"), ("userId", "gen_random_uuid()")],
        "StatusPageSubscriber" => &[PROJECT, ("statusPageId", "gen_random_uuid()")],
        "OpenStackProjectNotice" => &[
            PROJECT,
            ("openStackCloudId", "gen_random_uuid()"),
            ("openStackProjectId", "'os-1'"),
        ],
        "CustomNotificationChannel" => &[("name", "'Pager'")],
        // A device's slug is unique among the devices not deleted.
        "NetworkDevice" => &[
            PROJECT,
            ("name", "'core-1'"),
            ("slug", "'core-' || gen_random_uuid()"),
            ("hostname", "'10.0.0.1'"),
        ],
        "NetworkDeviceDiscoveryScan" => &[
            PROJECT,
            ("probeId", "gen_random_uuid()"),
            ("cidr", "'10.0.0.0/24'"),
        ],
        "WorkflowLog" => &[
            PROJECT,
            ("workflowId", "'00000000-0000-0000-0000-000000018672'"),
            ("logs", "'Scheduled.'"),
            ("workflowStatus", "'Scheduled'"),
        ],
        _ => &[],
    }
}

/// A row of every table the job reads, each of its credentials as `value_of` gives it. The
/// tables' ids.
async fn seed(
    pool: &PgPool,
    is_deleted: bool,
    value_of: impl Fn(&ColumnToEncrypt) -> Value,
) -> Res<BTreeMap<&'static str, Uuid>> {
    let mut tables: BTreeMap<&'static str, Vec<ColumnToEncrypt>> = BTreeMap::new();
    for target in columns() {
        tables.entry(target.table).or_default().push(target);
    }
    // Rows of their own, without the records they belong to.
    let mut connection = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "incomingEmailSecretKey")
           VALUES ($1, 1, $1, 'Mail', 'mail', $2) ON CONFLICT DO NOTHING"#,
    )
    .bind(WORKFLOW)
    .bind(encrypt("the key in its address", SECRET))
    .execute(&mut *connection)
    .await?;
    let mut ids = BTreeMap::new();
    for (table, targets) in tables {
        let id = Uuid::new_v4();
        ids.insert(table, id);
        let (mut names, mut values) = (String::new(), String::new());
        for (name, value) in required(table) {
            names.push_str(&format!(r#", "{name}""#));
            values.push_str(&format!(", {value}"));
        }
        for (index, target) in targets.iter().enumerate() {
            names.push_str(&format!(r#", "{}""#, target.column));
            values.push_str(&format!(", ${}", index + 3));
        }
        let statement = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "deletedAt"{names})
               VALUES ($1, 1, CASE WHEN $2 THEN now() END{values})"#
        );
        let mut insert = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(id)
            .bind(is_deleted);
        for target in &targets {
            let value = value_of(target);
            insert = match value {
                Value::String(text) => insert.bind(text),
                json => insert.bind(json),
            };
        }
        insert.execute(&mut *connection).await?;
    }
    sqlx::query("SET session_replication_role = origin")
        .execute(&mut *connection)
        .await?;
    Ok(ids)
}

/// What a column holds, as it is stored.
async fn stored(pool: &PgPool, target: &ColumnToEncrypt, id: Uuid) -> Res<Value> {
    let select = format!(
        r#"SELECT to_jsonb("{}") FROM "{}" WHERE "_id" = $1"#,
        target.column, target.table
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(select))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

/// What a column's readers read: every text of it that is ours, decrypted.
fn read(value: &Value) -> Value {
    match value {
        Value::String(text) => json!(read_stored_value(text, SECRET, None)),
        Value::Array(entries) => entries.iter().map(read).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), read(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

/// Whether nothing of a column is stored as written.
fn is_protected(target: &ColumnToEncrypt, value: &Value) -> bool {
    match encrypted_fields(target.table, target.column) {
        Some(fields) => plaintexts_of(value, Some(fields)).is_empty(),
        None => value
            .as_str()
            .is_some_and(|text| text.starts_with(ENCRYPTED_VALUE_PREFIX)),
    }
}

/// The upgrade happened `ago`: when each group's data migration ran.
async fn upgraded(pool: &PgPool, ago: Duration) -> Res<()> {
    let migrations: Vec<&str> = GROUPS.iter().map(|group| group.migration).collect();
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = ANY($1)"#)
        .bind(&migrations)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt")
           SELECT 1, "of", TRUE, now() - make_interval(secs => $1) FROM unnest($2::text[]) "of""#,
    )
    .bind(ago.num_seconds() as f64)
    .bind(&migrations)
    .execute(pool)
    .await?;
    Ok(())
}

async fn markers(pool: &PgPool) -> Res<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "name" FROM "DataMigrations" WHERE "name" LIKE 'CredentialsAtRest:%' ORDER BY "name""#,
    )
    .fetch_all(pool)
    .await?)
}

fn every_marker() -> Vec<String> {
    let mut markers: Vec<String> = GROUPS
        .iter()
        .map(|group| protected_marker(group.migration))
        .collect();
    markers.sort();
    markers
}

fn server(pool: &PgPool) -> ExecutorDeps {
    let mut env = EnvSource::new();
    env.set("ENCRYPTION_SECRET", SECRET);
    deps(pool, Vec::new()).0.with_env(env)
}

#[tokio::test]
async fn a_day_after_the_upgrade_every_credential_stored_as_written_is_encrypted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = server(&pool);
    let written = |target: &ColumnToEncrypt| {
        as_written(target, &format!("{}-{}", target.table, target.column))
    };
    let live = seed(&pool, false, written).await?;
    let deleted = seed(&pool, true, written).await?;

    // A day has not passed: a server of the release before may still read them as they are.
    upgraded(&pool, Duration::hours(23)).await?;
    run_job(&server, JOB, JobDeadline::none()).await?;
    for target in columns() {
        assert_eq!(
            stored(&pool, &target, live[target.table]).await?,
            written(&target)
        );
    }
    assert!(markers(&pool).await?.is_empty());

    // A day later each is encrypted where it is, a deleted row's too, and reads the same.
    upgraded(&pool, Duration::hours(25)).await?;
    let first = run_job(&server, JOB, JobDeadline::none()).await?;
    assert_eq!(first.records_processed, 2 * 42);
    for target in columns() {
        for id in [live[target.table], deleted[target.table]] {
            let value = stored(&pool, &target, id).await?;
            let name = format!("{}.{}", target.table, target.column);
            assert!(is_protected(&target, &value), "{name}: {value}");
            assert_eq!(read(&value), written(&target), "{name}");
        }
    }
    // The rest of a JSON value is as it was.
    let is_sets = |target: &ColumnToEncrypt| target.column == "snmpConfigs";
    let sets = columns().into_iter().find(is_sets).ok_or("snmpConfigs")?;
    let value = stored(&pool, &sets, live[sets.table]).await?;
    assert_eq!(
        (&value[0]["name"], &value[0]["snmpPort"]),
        (&json!("Core"), &json!(161))
    );

    // That run left nothing: the next finds it so, and records each group's marker. From then
    // on a run does nothing, whatever is stored.
    run_job(&server, JOB, JobDeadline::none()).await?;
    assert_eq!(markers(&pool).await?, every_marker());
    let later = seed(&pool, false, written).await?;
    let done = run_job(&server, JOB, JobDeadline::none()).await?;
    assert_eq!(done.records_processed, 0);
    let mail = columns()[1];
    assert_eq!(
        stored(&pool, &mail, later[mail.table]).await?,
        written(&mail)
    );
    Ok(())
}

#[tokio::test]
async fn a_ciphertext_is_never_encrypted_again_and_two_runs_at_once_encrypt_a_value_once(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let encrypted = |target: &ColumnToEncrypt| {
        ou_db_pg::encrypted_json::encrypt_json(
            &as_written(target, "kept"),
            encrypted_fields(target.table, target.column),
            SECRET,
        )
    };
    let before = seed(&pool, false, encrypted).await?;
    let mut as_stored = Vec::new();
    for target in columns() {
        as_stored.push(stored(&pool, &target, before[target.table]).await?);
    }
    let left = seed(&pool, false, |target| as_written(target, "left")).await?;
    upgraded(&pool, Duration::hours(25)).await?;

    let (now, deadline) = (Utc::now(), JobDeadline::none());
    let (one, two) = tokio::join!(
        run(&pool, SECRET, now, &deadline),
        run(&pool, SECRET, now, &deadline)
    );
    one?;
    two?;
    for (target, was) in columns().iter().zip(&as_stored) {
        assert_eq!(
            stored(&pool, target, before[target.table]).await?,
            *was,
            "{}.{}",
            target.table,
            target.column
        );
        let value = stored(&pool, target, left[target.table]).await?;
        assert!(is_protected(target, &value));
        assert_eq!(read(&value), as_written(target, "left"));
    }
    Ok(())
}

/// A row that cannot be read holds up no other. Nobody knows whether it holds a credential as
/// written, so its group is not recorded as done.
#[tokio::test]
async fn the_credentials_beside_a_row_that_cannot_be_read_are_encrypted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let left = seed(&pool, false, |target| as_written(target, "left")).await?;
    let unreadable = UnreadableRows::that_nobody_reads(&pool).await?;
    upgraded(&pool, Duration::hours(25)).await?;
    for _ in 0..2 {
        run(&pool, SECRET, Utc::now(), &JobDeadline::none()).await?;
    }
    for target in columns() {
        let value = stored(&pool, &target, left[target.table]).await?;
        assert!(is_protected(&target, &value), "{}", target.column);
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());
    let mut done = every_marker();
    done.retain(|marker| *marker != protected_marker("EncryptSnmpCredentials"));
    assert_eq!(markers(&pool).await?, done);
    Ok(())
}

#[tokio::test]
async fn a_run_that_cannot_go_on_records_nothing_and_the_next_goes_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let left = seed(&pool, false, |target| as_written(target, "left")).await?;
    let now = Utc::now();

    // Before the upgrade, with no data migration recorded, there is nothing to wait for.
    sqlx::query(r#"DELETE FROM "DataMigrations""#)
        .execute(&pool)
        .await?;
    let deadline = JobDeadline::none();
    for (_, outcome, written) in run(&pool, SECRET, now, &deadline).await? {
        assert_eq!(
            (outcome, written),
            (CredentialsAtRestOutcome::NotUpgradedYet, 0)
        );
    }
    upgraded(&pool, Duration::hours(25)).await?;
    // A run out of time reads nothing.
    let passed = JobDeadline::none();
    passed.end(DeadlineReason::Timeout("its time is up".to_string()));
    for (_, outcome, _) in run(&pool, SECRET, now, &passed).await? {
        assert_eq!(outcome, CredentialsAtRestOutcome::NotDoneYet);
    }
    for target in columns() {
        assert_eq!(
            stored(&pool, &target, left[target.table]).await?,
            as_written(&target, "left")
        );
    }
    assert!(markers(&pool).await?.is_empty());

    // Builds before this server's first release encrypted part of some groups and recorded them
    // as done: they get a pass of their own.
    for marker in [
        "CredentialsAtRest:EncryptGlobalConfigCredentials",
        "CredentialsAtRest:EncryptSnmpCredentials",
        "CredentialsAtRest:EncryptFormUploadedKeys",
    ] {
        sqlx::query(
            r#"INSERT INTO "DataMigrations" ("_id", "version", "name", "executed", "executedAt")
               VALUES ($1, 1, $2, true, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(marker)
        .execute(&pool)
        .await?;
    }
    for _ in 0..2 {
        run(&pool, SECRET, now, &deadline).await?;
    }
    for target in columns() {
        let value = stored(&pool, &target, left[target.table]).await?;
        assert!(is_protected(&target, &value), "{}", target.column);
    }
    assert_eq!(markers(&pool).await?, every_marker());
    Ok(())
}

#[tokio::test]
async fn the_webhook_addresses_logged_whole_while_the_upgrade_rolled_out_are_masked() -> TestResult
{
    const ADDRESS: &str = "https://hooks.acme.test/services/T0/secret";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = server(&pool);
    let now = Utc::now();
    upgraded(&pool, Duration::hours(25)).await?;
    let mut connection = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    let ciphertext = encrypt(ADDRESS, SECRET);
    // Logged since the day before the upgrade, and before that: those were masked at it.
    let (since, before) = (now - Duration::hours(40), now - Duration::days(9));
    let logs: [(&str, Option<String>, DateTime<Utc>); 5] = [
        (ADDRESS, Some(format!("Could not reach {ADDRESS}.")), since),
        ("https://hooks.acme.test", None, since),
        (
            "https://hooks.acme.test/•••",
            Some("Delivered.".to_string()),
            since,
        ),
        (&ciphertext, None, since),
        (ADDRESS, None, before),
    ];
    for (address, message, at) in logs {
        sqlx::query(
            r#"INSERT INTO "WebhookLog" ("_id", "version", "projectId", "webhookUrl", "statusMessage",
               "status", "createdAt", "updatedAt") VALUES ($1, 1, $1, $2, $3, 'Success', $4, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(address)
        .bind(message)
        .bind(at)
        .execute(&mut *connection)
        .await?;
    }
    for (message, at) in [
        (format!("Sending webhook to {ADDRESS}."), since),
        ("Sending webhook to Pager bridge.".to_string(), since),
        (format!("Sending webhook to {ADDRESS}. (old)"), before),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "userId",
               "userNotificationLogId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType",
               "statusMessage", "status", "createdAt", "updatedAt")
               VALUES ($1, 1, $1, $1, $1, $1, $1, 'Incident Created', $2, 'Sending', $3, $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(message)
        .bind(at)
        .execute(&mut *connection)
        .await?;
    }
    drop(connection);

    run_job(&server, JOB, JobDeadline::none()).await?;
    let logged: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "webhookUrl", "statusMessage" FROM "WebhookLog" ORDER BY "createdAt" DESC, "webhookUrl""#,
    )
    .fetch_all(&pool)
    .await?;
    let mut said: Vec<(&str, Option<&str>)> = logged
        .iter()
        .map(|(address, message)| (address.as_str(), message.as_deref()))
        .collect();
    said.sort_unstable();
    let mut expected = vec![
        (
            "https://hooks.acme.test/•••",
            Some("Could not reach https://hooks.acme.test/•••."),
        ),
        ("https://hooks.acme.test", None),
        ("https://hooks.acme.test/•••", Some("Delivered.")),
        ("•••", None),
        (ADDRESS, None),
    ];
    expected.sort_unstable();
    assert_eq!(said, expected);
    let mut lines: Vec<String> =
        sqlx::query_scalar(r#"SELECT "statusMessage"::text FROM "UserOnCallLogTimeline""#)
            .fetch_all(&pool)
            .await?;
    lines.sort();
    let mut expected = vec![
        format!("Sending webhook to {ADDRESS}. (old)"),
        "Sending webhook to Pager bridge.".to_string(),
        "Sending webhook.".to_string(),
    ];
    expected.sort();
    assert_eq!(lines, expected);
    assert!(markers(&pool)
        .await?
        .contains(&protected_marker("MaskWebhookAddressesInLogs")));
    Ok(())
}
