//! An email sent to a whole server (#17129): the address it was sent to lets everyone who reads
//! it open incidents, so it stands in no row that is written of the email.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, Services, TestResult, LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("incoming-emails-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("incoming-emails-", "cluster-0123456789");
const WEBHOOK_SECRET: &str = concat!("incoming-emails-", "webhook-0123456789");
const DOMAIN: &str = "in.example.com";

/// A project with two Incoming Email monitors, one with a generated address and one with an
/// address of its own choice: a word about a failure takes them offline and opens an incident and
/// an alert that repeat the email. The key of the first.
async fn monitors(pool: &PgPool, project: Uuid, custom_name: &str) -> TestResult<String> {
    let [offline, severity, alert_severity] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{project}', 1, 'Shop', 'shop-{project}');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational-{project}', '#22c55e', 1, TRUE, FALSE),
                  ('{offline}', 1, '{project}', 'Offline', 'offline-{project}', '#ef4444', 2, FALSE, TRUE);
           INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, '{project}', 'Identified', 'identified-{project}', '#ef4444', 1, TRUE, FALSE, FALSE),
                  (1, '{project}', 'Resolved', 'resolved-{project}', '#22c55e', 2, FALSE, FALSE, TRUE);
           INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, '{project}', 'Identified', '#ef4444', 1, TRUE, FALSE, FALSE),
                  (1, '{project}', 'Resolved', '#22c55e', 2, FALSE, FALSE, TRUE);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{project}', 'Critical', 'critical-{project}', '#ef4444', 1);
           INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{alert_severity}', 1, '{project}', 'Critical', 'critical-{project}', '#ef4444', 1);"#,
    )))
    .execute(pool)
    .await?;
    let opened = |severity_field: &str, severity: Uuid| {
        json!([{
            "id": "opened",
            "title": "{{emailSubject}}",
            "description": "To {{emailTo}} from {{emailFrom}}:\n{{emailBody}}",
            "remediationNotes": "Answer {{emailTo}}",
            severity_field: severity,
        }])
    };
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "failed",
                        "name": "Failed",
                        "filterCondition": "All",
                        "filters": [
                            { "checkOn": "Email Body", "filterType": "Contains", "value": "failed" },
                            { "checkOn": "Email To Address", "filterType": "Contains", "value": DOMAIN },
                        ],
                        "changeMonitorStatus": true,
                        "monitorStatusId": offline,
                        "createIncidents": true,
                        "incidents": opened("incidentSeverityId", severity),
                        "createAlerts": true,
                        "alerts": opened("alertSeverityId", alert_severity),
                    },
                }] },
            } },
        }] },
    });
    let key = Uuid::new_v4().to_string();
    for (name, custom_name) in [("Generated", None), ("Custom", Some(custom_name))] {
        let secret = custom_name.is_none().then_some(key.as_str());
        sqlx::query(
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "monitorSteps",
                   "incomingEmailSecretKey", "incomingEmailSecretKeyHash", "incomingEmailCustomLocalPart",
                   "currentMonitorStatusId")
               SELECT 1, $1, $2, $2 || $1::text, 'Incoming Email', $3, $4, $5, $6, "_id"
               FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState""#,
        )
        .bind(project)
        .bind(name)
        .bind(&steps)
        .bind(secret.map(|key| ou_crypto::encrypt(key, ENCRYPTION_SECRET)))
        .bind(secret.map(|key| ou_crypto::legacy_hash_bare(key, ENCRYPTION_SECRET)))
        .bind(custom_name)
        .execute(pool)
        .await?;
    }
    Ok(key)
}

/// An email to `address`, which it names in every place an email has for it.
fn email_to(address: &str) -> Value {
    let shout = address.to_uppercase();
    json!({
        "headers": format!(
            "Message-ID: <{}@shop.example>\nTo: Ops <{address}>\nDelivered-To: {shout}\nReceived: from mail.shop.example\n for <{address}>; Wed, 23 Dec 2026 02:00:00 +0000",
            Uuid::new_v4().simple()
        ),
        "to": format!("Ops <{address}>"),
        "from": "Cron <cron@shop.example>",
        "subject": format!("Backup of {address}"),
        "text": format!("The backup failed. Answer {address} or {shout}."),
        "html": format!("<a href=\"mailto:{address}\">{shout}</a>"),
        "envelope": json!({ "to": [address], "from": "cron@shop.example" }).to_string(),
        "attachment-info": json!({ "attachment1": { "filename": format!("{address}.log"), "type": "text/plain" } }).to_string(),
    })
}

/// How many rows of each table hold one of `texts`, in small letters, and how many a text that
/// was masked, of the tables with either. A queued email has to say which monitor it is for.
async fn rows_that_hold(pool: &PgPool, texts: &[String]) -> TestResult<Vec<(String, i64, i64)>> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    let mut found = Vec::new();
    for table in tables {
        let of = if table == "ou_jobs" {
            r#"WHERE "queue" <> 'MonitorIngest'"#
        } else {
            ""
        };
        let (held, masked): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FILTER (WHERE EXISTS (
                          SELECT FROM unnest($1::text[]) "sought" WHERE position("sought" IN lower("the row"::text)) > 0)),
                      COUNT(*) FILTER (WHERE position('[REDACTED]' IN "the row"::text) > 0)
               FROM "{table}" "the row" {of}"#
        )))
        .bind(texts)
        .fetch_one(pool)
        .await?;
        if held + masked > 0 {
            found.push((table, held, masked));
        }
    }
    Ok(found)
}

#[test]
fn no_row_written_of_an_email_says_where_it_was_sent() -> TestResult {
    on_a_stack_of_its_own(no_row_written_of_an_email_says_where_it_was_sent_on_its_stack)
}

async fn no_row_written_of_an_email_says_where_it_was_sent_on_its_stack() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((database, clickhouse)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let (project, custom_name) = (Uuid::new_v4(), "nightly-backups-4711");
    let key = monitors(&pool, project, custom_name).await?;

    let files = image()?;
    let settings = [
        ("CLICKHOUSE_DATABASE", database.database()),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ("INBOUND_EMAIL_DOMAIN", DOMAIN),
        ("INBOUND_EMAIL_WEBHOOK_SECRET", WEBHOOK_SECRET),
    ];
    let server = compose(&services.env(&settings), files.path(), Vec::new()).await?;
    mounted(&server).await?;
    let custom_address = format!("{custom_name}@{DOMAIN}");
    for address in [&format!("monitor-{key}@{DOMAIN}"), &custom_address] {
        let webhook = format!("/incoming-email/sendgrid/{WEBHOOK_SECRET}");
        let answer = post_json(&server.router, &webhook, &email_to(address), &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }

    // Everything is written once both emails are in the log and what they opened is followed up.
    let sought = [key, custom_address];
    let started = Instant::now();
    loop {
        let (opened, waiting): (Vec<i64>, i64) = sqlx::query_as(
            r#"SELECT ARRAY[(SELECT COUNT(*) FROM "Incident"), (SELECT COUNT(*) FROM "Alert"),
                          (SELECT COUNT(DISTINCT "incidentId") FROM "IncidentFeed"),
                          (SELECT COUNT(DISTINCT "alertId") FROM "AlertFeed")],
                      (SELECT COUNT(*) FROM "ou_jobs" WHERE "status" IN ('queued', 'running')
                         AND "queue" IN ('MonitorIngest', 'RecordCreatedFollowUp'))"#,
        )
        .fetch_one(&pool)
        .await?;
        let logs = clickhouse
            .execute(&format!(
                "SELECT count(), countIf(position(logBody, '[REDACTED]') > 0),
                        countIf(multiSearchAnyCaseInsensitive(logBody, ['{}', '{}']))
                 FROM MonitorLogV4 FORMAT JSONCompactEachRow",
                sought[0], sought[1]
            ))
            .await?;
        let logs: Value = serde_json::from_str(&logs)?;
        if opened == [2, 2, 2, 2] && waiting == 0 && logs[0] == 2 {
            assert_eq!(logs, json!([2, 2, 0]));
            break;
        }
        assert!(
            started.elapsed() < LIMIT,
            "{opened:?} opened, {waiting} jobs wait, {logs} logs"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let found = rows_that_hold(&pool, &sought).await?;
    assert!(found.iter().all(|(_, held, _)| *held == 0), "{found:?}");
    // What repeats the email repeats the rest of it.
    for table in ["Alert", "AlertFeed", "Incident", "IncidentFeed", "Monitor"] {
        let is_masked = |(name, _, masked): &(String, i64, i64)| name == table && *masked > 0;
        assert!(found.iter().any(is_masked), "{table}: {found:?}");
    }
    pool.close().await;
    Ok(())
}
