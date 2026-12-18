//! Data Security's Overview, and scanning or checking a store now.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn the_overview_counts_what_data_security_found_and_checks() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("SecurityViewer").await?;
    let (bucket, database, logs) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "sensitivity",
                                            "sensitivityOverride", "exposure", "dataCategories", "configurationReadAt",
                                            "contentScannedAt", "isArchived")
                   VALUES ('{bucket}', 1, '{{project}}', 'exports', 'a', 'AWS S3 Bucket', 'Internal', 'Restricted',
                           'Public', '["Health", "Financial"]', now(), now(), false),
                          ('{database}', 1, '{{project}}', 'orders', 'b', 'PostgreSQL', 'Confidential', NULL,
                           'Private', '["Financial"]', NULL, NULL, false),
                          ('{logs}', 1, '{{project}}', 'checkout', 'c', 'Logs', 'Public', NULL, 'Unknown', NULL,
                           NULL, now(), false),
                          ('{}', 1, '{{project}}', 'vault', 'd', 'Security Address Vault', 'Restricted', NULL,
                           'Public', '["Health"]', NULL, NULL, false),
                          ('{}', 1, '{{project}}', 'gone', 'e', 'PostgreSQL', 'Restricted', NULL, 'Public', NULL,
                           now(), now(), true)"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title",
                                                    "severity", "riskScore", "status", "resolution", "firstDetectedAt", "resolvedAt")
                   VALUES (1, '{{project}}', '{bucket}', 'i1', 'public-store', 'Anyone can read exports', 'Critical', 90,
                           'Open', NULL, now(), NULL),
                          (1, '{{project}}', '{database}', 'i2', 'no-owner', 'orders has no owner', 'Low', 10,
                           'Open', NULL, now() - interval '60 days', NULL),
                          (1, '{{project}}', '{logs}', 'i3', 'leak', 'Emails in logs', 'High', 50, 'Resolved',
                           'ContainedAtIngest', now() - interval '3 days', now() - interval '1 day'),
                          (1, '{{project}}', '{logs}', 'i4', 'leak', 'Keys in logs', 'High', 50, 'Resolved',
                           'FixedInCode', now() - interval '3 days', now() - interval '1 day')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey", "location",
                                                   "dataTypeId", "matchCount", "isScrubbed", "isSuppressed")
                   VALUES (1, '{{project}}', '{logs}', 'f1', 'body', 'email-address', 3, false, false),
                          (1, '{{project}}', '{logs}', 'f2', 'body', 'us-ssn', 3, true, false),
                          (1, '{{project}}', '{logs}', 'f3', 'body', 'iban', 3, false, true),
                          (1, '{{project}}', '{database}', 'f4', 'x', 'iban', 3, false, false)"#
            ),
            r#"INSERT INTO "CloudConnection" ("version", "projectId", "name", "provider", "secrets", "config")
               VALUES (1, '{project}', 'prod', 'aws', '', '{"dataSecurity": "content"}'),
                      (1, '{project}', 'dev', 'aws', '', '{}')"#,
        ])
        .await?;
    let (status, overview) = platform
        .post_api(
            &ada,
            "/data-security/overview",
            json!({ "timezone": "Pacific/Auckland" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["storeCount"], 3);
    assert_eq!(overview["evaluatedStoreCount"], 2);
    assert_eq!(overview["contentScannedStoreCount"], 2);
    assert_eq!(
        overview["storesBySensitivity"],
        json!({ "Restricted": 1, "Confidential": 1, "Internal": 0, "Public": 1 })
    );
    assert_eq!(
        overview["storesByCategory"],
        json!([
            { "category": "Financial", "storeCount": 2 },
            { "category": "Health", "storeCount": 1 }
        ])
    );
    assert_eq!(overview["exposedSensitiveStoreCount"], 1);
    assert_eq!(
        overview["openIssuesBySeverity"],
        json!({ "Critical": 1, "High": 0, "Medium": 0, "Low": 1 })
    );
    assert_eq!(overview["topIssues"][0]["title"], "Anyone can read exports");
    assert_eq!(overview["topIssues"][0]["dataStoreName"], "exports");
    let trend = overview["issueTrend"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(trend.len(), 30);
    let sum = |column: &str| -> i64 { trend.iter().filter_map(|day| day[column].as_i64()).sum() };
    assert_eq!(
        (sum("opened"), sum("resolved"), sum("contained")),
        (3, 2, 1)
    );
    assert_eq!(
        overview["resolutions"],
        json!({ "fixedAtSource": 1, "verifiedFixes": 1, "contained": 1, "other": 0 })
    );
    assert_eq!(overview["telemetryFindingCount"], 2);
    assert_eq!(overview["unscrubbedTelemetryFindingCount"], 1);
    assert_eq!(overview["connectionsWithoutContentAccess"], 1);
    assert_eq!(overview["hasCloudConnection"], true);
    // A zone nobody knows leaves the days UTC's.
    let (status, _) = platform
        .post_api(
            &ada,
            "/data-security/overview",
            json!({ "timezone": "Mars/Base" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_store_is_scanned_and_checked_now_when_something_scans_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("SecurityMember").await?;
    let (database, bucket, connection) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
                   VALUES ('{connection}', 1, '{{project}}', 'prod', 'aws', '')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                                            "cloudConnectionId", "nextContentScanAt")
                   VALUES ('{database}', 1, '{{project}}', 'orders', 'a', 'PostgreSQL', 'self-managed', NULL,
                           now() + interval '1 day'),
                          ('{bucket}', 1, '{{project}}', 'exports', 'b', 'AWS S3 Bucket', 'aws', '{connection}', NULL)"#
            ),
        ])
        .await?;
    let scan = format!("/data-store/{database}/scan-now");
    let (status, answer) = platform.post_api(&ada, &scan, json!({})).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(
        platform.take_jobs("DataSecurity:ScanStore").await?,
        vec![json!({ "projectId": platform.project, "dataStoreId": database.to_string() })]
    );
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "nextContentScanAt" <= now() AS "isDue" FROM "DataStore" WHERE "_id" = '{database}'"#
            ))
            .await?,
        vec![json!({ "isDue": true })]
    );
    let check = format!("/data-store/{database}/check-now");
    let (status, answer) = platform.post_api(&ada, &check, json!({})).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(
        platform.take_jobs("DataSecurity:EvaluateProject").await?,
        vec![json!({ "projectId": platform.project })]
    );

    // A cloud's store is not read again here, and says so.
    let (status, answer) = platform
        .post_api(&ada, &format!("/data-store/{bucket}/check-now"), json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        answer["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("OneUptime does not read cloud accounts"),
        "{answer}"
    );
    assert!(platform
        .take_jobs("DataSecurity:EvaluateProject")
        .await?
        .is_empty());

    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "isContentScanEnabled" = false WHERE "_id" = '{database}'"#
        )])
        .await?;
    for (path, why) in [
        (
            scan,
            "Content scanning is off for this store. Turn it on in its Settings.",
        ),
        (
            format!("/data-store/{}/scan-now", Uuid::new_v4()),
            "Data store not found.",
        ),
        (
            format!("/data-store/{}/check-now", Uuid::new_v4()),
            "Data store not found.",
        ),
    ] {
        let told: (StatusCode, Value) = platform.post_api(&ada, &path, json!({})).await?;
        assert_eq!(told, (StatusCode::BAD_REQUEST, refused(why)), "{path}");
    }
    assert!(platform
        .take_jobs("DataSecurity:ScanStore")
        .await?
        .is_empty());
    Ok(())
}
