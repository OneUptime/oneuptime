//! Data Security's Overview, scanning or checking a store now, and what the record says of a store
//! OneUptime declares.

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

    // A cloud's store queues a read of its connection alongside project evaluation.
    let (status, answer) = platform
        .post_api(&ada, &format!("/data-store/{bucket}/check-now"), json!({}))
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(
        platform.take_jobs("DataSecurity:ReadConnection").await?,
        vec![json!({ "projectId": platform.project, "cloudConnectionId": connection.to_string() })]
    );
    assert_eq!(
        platform.take_jobs("DataSecurity:EvaluateProject").await?,
        vec![json!({ "projectId": platform.project })]
    );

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

#[tokio::test]
async fn a_declared_store_s_page_says_what_oneuptime_keeps_why_for_how_long_and_who_reads_it(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("SecurityViewer").await?;
    let (events, vault, database) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            // The project keeps its security events for 45 days.
            r#"UPDATE "Project" SET "telemetryRetentionConfig" = '{"securityEvents": {"default": 45}}'
               WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "purpose", "retention")
                   VALUES ('{events}', 1, '{{project}}', 'Security Events', 'a', 'Security Events', NULL, '  '),
                          ('{vault}', 1, '{{project}}', 'Security Address Vault', 'b', 'Security Address Vault',
                           ' Finding who attacked us ', '90 days'),
                          ('{database}', 1, '{{project}}', 'orders', 'c', 'PostgreSQL', NULL, NULL)"#
            ),
        ])
        .await?;

    // OneUptime's own words, its retention the project's for security events, read now.
    let (status, answer) = platform
        .post_api(&ada, &format!("/data-store/{events}/declared"), json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let declared = &answer["declared"];
    assert_eq!(declared["kind"], "Security Events");
    assert_eq!(
        declared["purpose"],
        "Network and information security (GDPR Recital 49)"
    );
    assert_eq!(declared["retentionInDays"], 45);
    assert_eq!(declared["retentionBasis"], "security-events");
    assert_eq!(declared["retentionText"], "45\u{a0}days");
    assert_eq!(declared["isPurposeTheTeams"], false);
    assert_eq!(declared["isRetentionTheTeams"], false);
    assert_eq!(declared["readers"], "roles");
    let permissions = declared["readPermissions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        permissions.contains(&json!("ReadSecurityEvent")),
        "{declared}"
    );
    assert!(permissions.contains(&json!("SecurityViewer")), "{declared}");
    let names = declared["readerNames"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(names.len(), permissions.len());
    assert!(names.contains(&json!("Read Security Event")), "{declared}");
    assert_eq!(
        declared["dataTypeNames"],
        json!(["IP address", "Username", "Email address"])
    );
    assert_eq!(
        declared["fields"],
        json!([
            "principalIp",
            "targetIp",
            "principalUser",
            "targetUser",
            "observables"
        ])
    );
    assert_eq!(
        (&answer["purpose"], &answer["retention"]),
        (
            &json!("Network and information security (GDPR Recital 49)"),
            &json!("45\u{a0}days")
        )
    );

    // A vault nobody reads but Security Events' scans, its purpose and retention the team's.
    let (status, answer) = platform
        .post_api(&ada, &format!("/data-store/{vault}/declared"), json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let declared = &answer["declared"];
    assert_eq!(declared["retentionInDays"], 30);
    assert_eq!(
        declared["retentionText"],
        "30\u{a0}days after an address was last seen"
    );
    assert_eq!(declared["readers"], "security-events-scans-only");
    assert_eq!(declared["readPermissions"], json!([]));
    assert_eq!(declared["readerNames"], json!([]));
    assert_eq!(declared["isPurposeTheTeams"], true);
    assert_eq!(declared["isRetentionTheTeams"], true);
    assert_eq!(answer["purpose"], "Finding who attacked us");
    assert_eq!(answer["retention"], "90 days");

    // A store Data Security's scans find is no declared store; one not there is not found.
    let (status, answer) = platform
        .post_api(&ada, &format!("/data-store/{database}/declared"), json!({}))
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("OneUptime declares only its own security stores: this store is found by Data Security's scans.")
        )
    );
    let (status, answer) = platform
        .post_api(
            &ada,
            &format!("/data-store/{}/declared", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::NOT_FOUND,
            refused("This data store could not be found.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn one_decision_is_made_on_the_findings_like_it_the_person_keeps_ticked() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("SecurityMember").await?;
    let (orders, payments, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let [decided, same_store, other_store, on_gone, other_type, settled, free_text] =
        [(); 7].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isArchived")
                   VALUES ('{orders}', 1, '{{project}}', 'orders', 'a', 'PostgreSQL', false),
                          ('{payments}', 1, '{{project}}', 'payments', 'b', 'MySQL', false),
                          ('{gone}', 1, '{{project}}', 'legacy', 'c', 'PostgreSQL', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                                                   "locationKind", "dataTypeId", "dataTypeName", "matchCount", "confidence",
                                                   "isSuppressed", "suppressedReason", "isConfirmed")
                   VALUES ('{decided}', 1, '{{project}}', '{orders}', 'f1', 'public.orders.card_number', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'Medium', true, 'Test cards only', false),
                          ('{same_store}', 1, '{{project}}', '{orders}', 'f2', 'public.refunds.card_number', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'High', false, NULL, false),
                          ('{other_store}', 1, '{{project}}', '{payments}', 'f3', 'shop.payments.cardNumber', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'Low', false, NULL, false),
                          ('{on_gone}', 1, '{{project}}', '{gone}', 'f4', 'public.old.card_number', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'Low', false, NULL, false),
                          ('{other_type}', 1, '{{project}}', '{orders}', 'f5', 'public.orders.card_number', 'Column',
                           'iban', 'IBAN', 3, 'Low', false, NULL, false),
                          ('{settled}', 1, '{{project}}', '{payments}', 'f6', 'shop.cards.card_number', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'Low', false, NULL, true),
                          ('{free_text}', 1, '{{project}}', '{orders}', 'f7', 'public.notes.body', 'Column',
                           'credit-card-number', 'Credit card number', 3, 'Low', false, NULL, false)"#
            ),
        ])
        .await?;

    // Listed: the undecided findings of its type in a field of its name, on the stores the person
    // may read and not archived - this store's first.
    let similar = format!("/data-store-finding/{decided}/similar");
    let (status, listed) = platform.post_api(&ada, &similar, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["findingId"], decided.to_string());
    assert_eq!(listed["decision"], "NotSensitive");
    assert_eq!(listed["reason"], "Test cards only");
    assert_eq!(listed["hasName"], true);
    assert_eq!(
        listed["findings"],
        json!([
            {
                "findingId": same_store.to_string(),
                "dataStoreId": orders.to_string(),
                "storeName": "orders",
                "storeKind": "PostgreSQL",
                "location": "public.refunds.card_number",
                "locationKind": "Column",
                "dataTypeId": "credit-card-number",
                "dataTypeName": "Credit card number",
                "confidence": "High",
                "aiVerdict": "",
                "isSameStore": true,
            },
            {
                "findingId": other_store.to_string(),
                "dataStoreId": payments.to_string(),
                "storeName": "payments",
                "storeKind": "MySQL",
                "location": "shop.payments.cardNumber",
                "locationKind": "Column",
                "dataTypeId": "credit-card-number",
                "dataTypeName": "Credit card number",
                "confidence": "Low",
                "aiVerdict": "",
                "isSameStore": false,
            },
        ])
    );

    // Applied to what stays ticked and is still alike: the rest are left as they were.
    let (status, applied) = platform
        .post_api(
            &ada,
            &format!("/data-store-finding/{decided}/apply-to-similar"),
            json!({
                "findingIds": [
                    same_store.to_string(),
                    other_store.to_string().to_uppercase(),
                    on_gone.to_string(),
                    other_type.to_string(),
                    same_store.to_string(),
                    "not an id",
                ]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(
        applied,
        json!({ "decision": "NotSensitive", "applied": 2, "skipped": 2 })
    );
    let rows = platform
        .read(&format!(
            r#"SELECT "_id"::text AS "id", "isSuppressed", "suppressedReason" FROM "DataStoreFinding"
               WHERE "_id" IN ('{same_store}', '{other_store}', '{on_gone}', '{other_type}', '{free_text}')
               ORDER BY "findingKey""#
        ))
        .await?;
    assert_eq!(
        rows,
        vec![
            json!({ "id": same_store.to_string(), "isSuppressed": true, "suppressedReason": "Test cards only" }),
            json!({ "id": other_store.to_string(), "isSuppressed": true, "suppressedReason": "Test cards only" }),
            json!({ "id": on_gone.to_string(), "isSuppressed": false, "suppressedReason": null }),
            json!({ "id": other_type.to_string(), "isSuppressed": false, "suppressedReason": null }),
            json!({ "id": free_text.to_string(), "isSuppressed": false, "suppressedReason": null }),
        ]
    );
    let _ = settled;

    // A finding in free text has no name to be alike by; one nobody decided is decided first.
    let (status, listed) = platform
        .post_api(
            &ada,
            &format!("/data-store-finding/{free_text}/similar"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["hasName"], false);
    assert_eq!(listed["decision"], "");
    assert_eq!(listed["findings"], json!([]));
    let told = platform
        .post_api(
            &ada,
            &format!("/data-store-finding/{free_text}/apply-to-similar"),
            json!({ "findingIds": [] }),
        )
        .await?;
    assert_eq!(
        told,
        (
            StatusCode::BAD_REQUEST,
            refused("Confirm this finding or mark it as not sensitive first: Apply to similar makes the same decision on the findings like it.")
        )
    );
    let told = platform
        .post_api(
            &ada,
            &format!("/data-store-finding/{decided}/apply-to-similar"),
            json!({ "findingIds": "all" }),
        )
        .await?;
    assert_eq!(
        told,
        (
            StatusCode::BAD_REQUEST,
            refused("Say which findings to apply the decision to, as a list of their ids.")
        )
    );
    let told = platform
        .post_api(
            &ada,
            &format!("/data-store-finding/{}/similar", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        told,
        (
            StatusCode::NOT_FOUND,
            refused("This finding could not be found.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn label_scoped_caller_overview_and_store_actions_isolate_cross_label_resources() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let team_a = Uuid::new_v4().to_string();
    let team_b = Uuid::new_v4().to_string();
    let (viewer_a, _) = platform
        .member_with(&[("SecurityViewer", &[team_a.clone()][..])])
        .await?;
    let (store_only_a, _) = platform
        .member_with(&[("ReadDataStore", &[team_a.clone()][..])])
        .await?;
    let (operator_a, _) = platform
        .member_with(&[("SecurityMember", &[team_a.clone()][..])])
        .await?;

    let (store_a, logs_a, store_b, logs_b, conn_b) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{team_a}', 1, '{{project}}', 'team-a', 'team-a', '#111111'),
                          ('{team_b}', 1, '{{project}}', 'team-b', 'team-b', '#222222')"#
            ),
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
                   VALUES ('{conn_b}', 1, '{{project}}', 'prod-b', 'aws', '')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                                            "cloudConnectionId", "sensitivity", "exposure", "dataCategories",
                                            "configurationReadAt", "contentScannedAt", "isArchived",
                                            "isContentScanEnabled", "nextContentScanAt")
                   VALUES ('{store_a}', 1, '{{project}}', 'orders-a', 'a1', 'PostgreSQL', 'self-managed', NULL,
                           'Restricted', 'Public', '["Financial"]', now(), now(), false, true,
                           now() + interval '1 day'),
                          ('{logs_a}', 1, '{{project}}', 'logs-a', 'a2', 'Logs', 'self-managed', NULL,
                           'Public', 'Unknown', NULL, NULL, now(), false, true, NULL),
                          ('{store_b}', 1, '{{project}}', 'secret-team-b-db', 'b1', 'AWS S3 Bucket', 'aws', '{conn_b}',
                           'Restricted', 'Public', '["Health"]', now(), now(), false, false,
                           now() + interval '1 day'),
                          ('{logs_b}', 1, '{{project}}', 'secret-team-b-logs', 'b2', 'Logs', 'self-managed', NULL,
                           'Public', 'Unknown', NULL, NULL, now(), false, true, NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{store_a}', '{team_a}'), ('{logs_a}', '{team_a}'),
                          ('{store_b}', '{team_b}'), ('{logs_b}', '{team_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title",
                                                    "severity", "riskScore", "status", "resolution", "firstDetectedAt", "resolvedAt")
                   VALUES (1, '{{project}}', '{store_a}', 'ia1', 'public-store', 'Team A public store', 'High', 60,
                           'Open', NULL, now(), NULL),
                          (1, '{{project}}', '{logs_a}', 'ia2', 'leak', 'Team A resolved leak', 'Medium', 40,
                           'Resolved', 'FixedInCode', now() - interval '2 days', now() - interval '1 day'),
                          (1, '{{project}}', '{store_b}', 'ib1', 'public-store', 'SECRET TEAM B BREACH', 'Critical', 99,
                           'Open', NULL, now(), NULL),
                          (1, '{{project}}', '{logs_b}', 'ib2', 'leak', 'SECRET TEAM B CONTAINED', 'High', 70,
                           'Resolved', 'ContainedAtIngest', now() - interval '2 days', now() - interval '1 day')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey", "location",
                                                   "dataTypeId", "matchCount", "isScrubbed", "isSuppressed")
                   VALUES (1, '{{project}}', '{logs_a}', 'fa1', 'body', 'email-address', 4, false, false),
                          (1, '{{project}}', '{logs_b}', 'fb1', 'body', 'us-ssn', 9, false, false)"#
            ),
        ])
        .await?;

    // 1. Overview for team-a SecurityViewer: strictly counts team-a stores, issues, resolutions, trend, and findings.
    let (status, overview) = platform
        .post_api(&viewer_a, "/data-security/overview", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    let serialized = overview.to_string();
    assert!(
        !serialized.contains("secret-team-b"),
        "leaked team-b store: {serialized}"
    );
    assert!(
        !serialized.contains("SECRET TEAM B"),
        "leaked team-b issue: {serialized}"
    );
    assert_eq!(overview["storeCount"], 2);
    assert_eq!(overview["evaluatedStoreCount"], 2);
    assert_eq!(overview["contentScannedStoreCount"], 2);
    assert_eq!(overview["exposedSensitiveStoreCount"], 1);
    assert_eq!(
        overview["storesBySensitivity"],
        json!({ "Restricted": 1, "Confidential": 0, "Internal": 0, "Public": 1 })
    );
    assert_eq!(
        overview["storesByCategory"],
        json!([{ "category": "Financial", "storeCount": 1 }])
    );
    assert_eq!(
        overview["openIssuesBySeverity"],
        json!({ "Critical": 0, "High": 1, "Medium": 0, "Low": 0 })
    );
    assert_eq!(
        overview["topIssues"].as_array().map(Vec::len),
        Some(1),
        "{overview}"
    );
    assert_eq!(overview["topIssues"][0]["title"], "Team A public store");
    assert_eq!(overview["topIssues"][0]["dataStoreName"], "orders-a");
    let trend = overview["issueTrend"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let sum = |col: &str| -> i64 { trend.iter().filter_map(|d| d[col].as_i64()).sum() };
    assert_eq!(
        (sum("opened"), sum("resolved"), sum("contained")),
        (2, 1, 0)
    );
    assert_eq!(
        overview["resolutions"],
        json!({ "fixedAtSource": 1, "verifiedFixes": 1, "contained": 0, "other": 0 })
    );
    assert_eq!(overview["telemetryFindingCount"], 1);
    assert_eq!(overview["unscrubbedTelemetryFindingCount"], 1);

    // 2. Overview for ReadDataStore-only (team-a) caller: succeeds with team-a stores and zero issues/findings.
    let (status, store_only_overview) = platform
        .post_api(&store_only_a, "/data-security/overview", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{store_only_overview}");
    assert_eq!(store_only_overview["storeCount"], 2);
    assert_eq!(
        store_only_overview["openIssuesBySeverity"],
        json!({ "Critical": 0, "High": 0, "Medium": 0, "Low": 0 })
    );
    assert_eq!(store_only_overview["topIssues"], json!([]));
    assert_eq!(store_only_overview["telemetryFindingCount"], 0);

    // 3. scan-now on team-b store (even with isContentScanEnabled=false) returns Data store not found, mutates nothing, queues no job.
    let (status, answer) = platform
        .post_api(
            &operator_a,
            &format!("/data-store/{store_b}/scan-now"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Data store not found."))
    );
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "nextContentScanAt" <= now() AS "isDue" FROM "DataStore" WHERE "_id" = '{store_b}'"#
            ))
            .await?,
        vec![json!({ "isDue": false })]
    );
    assert!(platform
        .take_jobs("DataSecurity:ScanStore")
        .await?
        .is_empty());

    // 4. check-now on team-b store returns Data store not found and queues zero jobs.
    let (status, answer) = platform
        .post_api(
            &operator_a,
            &format!("/data-store/{store_b}/check-now"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Data store not found."))
    );
    assert!(platform
        .take_jobs("DataSecurity:ReadConnection")
        .await?
        .is_empty());
    assert!(platform
        .take_jobs("DataSecurity:EvaluateProject")
        .await?
        .is_empty());

    // 5. scan-now and check-now on team-a store succeed for team-a operator.
    let (status, answer) = platform
        .post_api(
            &operator_a,
            &format!("/data-store/{store_a}/scan-now"),
            json!({}),
        )
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(
        platform.take_jobs("DataSecurity:ScanStore").await?,
        vec![json!({ "projectId": platform.project, "dataStoreId": store_a.to_string() })]
    );
    let (status, answer) = platform
        .post_api(
            &operator_a,
            &format!("/data-store/{store_a}/check-now"),
            json!({}),
        )
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(
        platform.take_jobs("DataSecurity:EvaluateProject").await?,
        vec![json!({ "projectId": platform.project })]
    );
    Ok(())
}
