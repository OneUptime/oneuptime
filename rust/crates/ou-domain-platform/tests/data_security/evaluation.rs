//! Evaluation against a real PostgreSQL: a store that is public, unencrypted and holds card
//! numbers opens its issues, a security case, an alert and an email to its owners; each ends
//! when its check passes, and a person's verdicts are kept.

use crate::support::{at, texts, Harness, TestResult};
use chrono::Utc;
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::data_security::evaluator::{evaluate_project, EvaluationResult};
use ou_domain_platform::data_security::jobs::queue_evaluation;
use ou_domain_platform::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use ou_domain_platform::security_entity_risk::score::Observation;
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

/// Each issue: its check, its status, how bad it is and what its check saw.
const VERDICTS: &str = r#"SELECT concat_ws(' ', "checkId", "status", "severity", "evidence") AS "issue"
    FROM "DataSecurityIssue" ORDER BY "checkId""#;

const ISSUES: &str = r#"SELECT "checkId", "title", "severity", "status", "resolution", "riskScore",
    "evidence", "reopenCount" FROM "DataSecurityIssue" WHERE "deletedAt" IS NULL ORDER BY "checkId""#;

/// A public S3 bucket its cloud's API was read of, in which a scan found card numbers; its id.
async fn bucket(h: &Harness) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "environment", "region", "estimatedRecords",
                   "configurationReadAt", "posture")
               VALUES ('{id}', 1, '{{project}}', 'invoices', 'cloud:aws:invoices', 'AWS S3 Bucket', 'aws',
                   'Object storage', 'Production', 'us-east-1', 5000, '2026-12-17T07:00:00Z',
                   '{{"readAt": "2026-12-17T07:00:00.000Z", "publicRead": true,
                      "publicReason": "its bucket policy allows everyone", "blockPublicAccess": false,
                      "encryptedAtRest": false, "accessLogging": true, "versioning": true}}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
               VALUES (1, '{{project}}', '{id}', 'a', 'credit-card-number', 'invoices.csv', 'High', 12, '2026-12-16T07:00:00Z'),
                      (1, '{{project}}', '{id}', 'b', 'iban', 'old.csv', 'High', 3, '2026-10-01T07:00:00Z')"#
        ),
    ])
    .await?;
    Ok(id)
}

async fn set_posture(h: &Harness, changes: &str) -> TestResult {
    h.run(&[&format!(
        r#"UPDATE "DataStore" SET "posture" = "posture" || '{changes}'"#
    )])
    .await
}

fn issue<'a>(issues: &'a [Value], check: &str) -> TestResult<&'a Value> {
    issues
        .iter()
        .find(|issue| issue["checkId"] == check)
        .ok_or_else(|| format!("no issue of {check}: {issues:?}").into())
}

#[tokio::test]
async fn a_public_store_of_card_numbers_opens_issues_a_case_an_alert_and_an_email() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = bucket(&h).await?;
    let ada = h.member("ada@example.com").await?;
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
               VALUES (1, '{{project}}', '{ada}', '{store}', true)"#
        ),
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "raiseAlertsForCriticalIssues")
           VALUES (1, '{project}', true)"#,
    ])
    .await?;
    let now = at("2026-12-17T08:00:00Z");
    let first = h.evaluate(now).await?;
    let issues = h.read(ISSUES).await?;
    assert_eq!(
        first,
        EvaluationResult {
            stores: 1,
            opened: issues.len(),
            closed: 0
        }
    );
    let public = issue(&issues, "public-read")?;
    assert_eq!(public["severity"], "Critical");
    assert_eq!(public["status"], "Open");
    assert_eq!(public["title"], "Anyone on the internet can read it");
    // An owned store has an owner.
    assert!(issue(&issues, "no-owner").is_err());

    // The store's lists read what was found: by the fresh finding alone.
    let summary = h
        .read(
            r#"SELECT "sensitivity", "dataTypeIds", "exposure", "findingCount", "openIssueCount",
                        "highestIssueSeverity", "riskScore" FROM "DataStore""#,
        )
        .await?;
    let worst = issues
        .iter()
        .filter_map(|issue| issue["riskScore"].as_i64())
        .max();
    assert_eq!(
        summary,
        vec![json!({
            "sensitivity": "Restricted",
            "dataTypeIds": ["credit-card-number"],
            "exposure": "Public",
            "findingCount": 1,
            "openIssueCount": issues.len(),
            "highestIssueSeverity": "Critical",
            "riskScore": worst,
        })]
    );

    // A case about the store, in Security Operations, with each Critical issue's detection.
    let critical: Vec<&Value> = issues
        .iter()
        .filter(|issue| issue["severity"] == "Critical")
        .collect();
    let cases = h
        .read(r#"SELECT "source", "groupingKey", "entities", "detectionCount" FROM "SecurityCase""#)
        .await?;
    assert_eq!(cases.len(), 1, "{cases:?}");
    assert_eq!(cases[0]["source"], "Data Security");
    assert!(
        cases[0]["entities"]
            .to_string()
            .contains("data-store:cloud:aws:invoices"),
        "{cases:?}"
    );
    // The store is listed under the name its case gives it, so its first issues count for more.
    assert_eq!(
        h.read(
            r#"SELECT entry."value", entry."criticality" AS "listed", risk."criticality" AS "counted"
                 FROM "SecurityEntityCriticality" entry
                 JOIN "SecurityEntityRisk" risk ON lower(risk."entityValue") = lower(entry."value")"#
        )
        .await?,
        [json!({
            "value": "data-store:cloud:aws:invoices",
            "listed": "Extreme",
            "counted": "Extreme",
        })]
    );
    // Each Critical issue links to the case and to its alert.
    let links = h
        .read(
            r#"SELECT "checkId", "securityCaseId" IS NOT NULL AS "case", "alertId" IS NOT NULL AS "alert"
                 FROM "DataSecurityIssue" WHERE "severity" = 'Critical' ORDER BY "checkId""#,
        )
        .await?;
    assert_eq!(links.len(), critical.len());
    assert!(
        links
            .iter()
            .all(|link| link["case"] == json!(true) && link["alert"] == json!(true)),
        "{links:?}"
    );

    // An alert for each, about the issue by its fingerprint.
    let alerts = h
        .read(r#"SELECT alert."title", alert."seriesFingerprint", issue."_id" AS "issue", state."name" AS "state"
                 FROM "Alert" alert JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
                 JOIN "DataSecurityIssue" issue ON issue."alertId" = alert."_id"
                 WHERE issue."checkId" = 'public-read'"#)
        .await?;
    assert_eq!(alerts.len(), 1);
    assert_eq!(
        alerts[0]["title"],
        "Data Security: Anyone on the internet can read it (invoices)"
    );
    assert_eq!(alerts[0]["state"], "Identified");
    assert_eq!(
        alerts[0]["seriesFingerprint"],
        json!(format!(
            "data-security-issue:{}",
            alerts[0]["issue"].as_str().unwrap_or_default()
        ))
    );

    // One email to the owner, naming every issue and no sample.
    let sent = h.mailbox.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (to, subject, html) = &sent[0];
    assert_eq!(to, "ada@example.com");
    assert_eq!(
        subject,
        &format!("Data Security: {} new issues on invoices", issues.len())
    );
    assert!(html.contains("Anyone on the internet can read it"));
    assert!(html.contains(&format!("data-security/stores/{store}")));
    let timeline = h
        .read(r#"SELECT feed."dataSecurityIssueFeedEventType" AS "type" FROM "DataSecurityIssueFeed" feed
                 JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
                 WHERE issue."checkId" = 'public-read' ORDER BY feed."createdAt""#)
        .await?;
    assert_eq!(
        texts(&timeline, "type"),
        [
            "IssueOpened",
            "OwnersNotified",
            "SecurityCaseOpened",
            "AlertRaised"
        ]
    );

    // Nothing changed: nothing opens, nobody is mailed or paged again.
    let again = evaluate_project(&h.deps, h.project, at("2026-12-17T08:10:00Z")).await?;
    assert_eq!(
        again,
        EvaluationResult {
            stores: 1,
            opened: 0,
            closed: 0
        }
    );
    assert_eq!(h.mailbox.sent().len(), 1);
    assert_eq!(h.read(ISSUES).await?, issues);

    // Made private: its issue resolves by its check, and its alert with it.
    set_posture(&h, r#"{"publicRead": false, "blockPublicAccess": true}"#).await?;
    let fixed = evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert!(fixed.closed >= 1 && fixed.opened == 0, "{fixed:?}");
    let issues = h.read(ISSUES).await?;
    let public = issue(&issues, "public-read")?;
    assert_eq!(
        (&public["status"], &public["resolution"]),
        (&json!("Resolved"), &json!("CheckPassed"))
    );
    let state = h
        .read(
            r#"SELECT state."name" FROM "Alert" alert
                 JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
                 JOIN "DataSecurityIssue" issue ON issue."alertId" = alert."_id"
                 WHERE issue."checkId" = 'public-read'"#,
        )
        .await?;
    assert_eq!(texts(&state, "name"), ["Resolved"]);

    // Public again: the same issue opens again, saying it did.
    set_posture(&h, r#"{"publicRead": true}"#).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T10:00:00Z")).await?;
    let issues = h.read(ISSUES).await?;
    let public = issue(&issues, "public-read")?;
    assert_eq!(
        (
            &public["status"],
            &public["resolution"],
            &public["reopenCount"]
        ),
        (&json!("Open"), &Value::Null, &json!(1))
    );
    Ok(())
}

#[tokio::test]
async fn what_a_person_decided_is_kept_until_it_runs_out() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    h.run(&[
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Accepted', "acceptedReason" = 'Public docs',
             "acceptedUntil" = '2026-12-31T00:00:00Z' WHERE "checkId" = 'public-read'"#,
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Not an issue' WHERE "checkId" = 'no-owner'"#,
    ])
    .await?;
    let status = |issues: &[Value]| -> TestResult<(Value, Value)> {
        Ok((
            issue(issues, "public-read")?["status"].clone(),
            issue(issues, "no-owner")?["status"].clone(),
        ))
    };
    let kept = evaluate_project(&h.deps, h.project, at("2026-12-18T08:00:00Z")).await?;
    assert_eq!((kept.opened, kept.closed), (0, 0));
    assert_eq!(
        status(&h.read(ISSUES).await?)?,
        (json!("Accepted"), json!("Not an issue"))
    );
    // The acceptance ran out while its check still fails: it opens again.
    let expired = evaluate_project(&h.deps, h.project, at("2027-01-01T08:00:00Z")).await?;
    assert_eq!(expired.opened, 1);
    assert_eq!(
        status(&h.read(ISSUES).await?)?,
        (json!("Open"), json!("Not an issue"))
    );
    Ok(())
}

#[tokio::test]
async fn a_check_turned_off_resolves_its_issue_and_checks_turned_off_leave_every_one() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    h.run(&[
        r#"INSERT INTO "DataSecurityCheckSetting" ("version", "projectId", "checkId", "isEnabled", "severityOverride")
           VALUES (1, '{project}', 'public-read', false, null), (1, '{project}', 'no-owner', true, 'Low')"#,
    ])
    .await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    let issues = h.read(ISSUES).await?;
    let public = issue(&issues, "public-read")?;
    assert_eq!(
        (&public["status"], &public["resolution"]),
        (&json!("Resolved"), &json!("NoLongerChecked"))
    );
    assert_eq!(issue(&issues, "no-owner")?["severity"], "Low");

    // With the project's checks off, nothing opens and nothing closes.
    set_posture(&h, r#"{"encryptedAtRest": true}"#).await?;
    h.run(&[r#"UPDATE "DataSecuritySetting" SET "isConfigurationScanEnabled" = false"#])
        .await?;
    let off = evaluate_project(&h.deps, h.project, at("2026-12-17T10:00:00Z")).await?;
    assert_eq!(off, EvaluationResult::default());
    assert_eq!(h.read(ISSUES).await?, issues);
    Ok(())
}

#[tokio::test]
async fn a_fact_nobody_could_read_keeps_its_issue_and_one_the_store_has_not_ends_it() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    set_posture(
        &h,
        r#"{"publicWrite": true, "sharedWithExternal": ["999988887777"]}"#,
    )
    .await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    h.run(&[
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Accepted', "acceptedReason" = 'Until spring',
             "acceptedUntil" = '2027-03-01T00:00:00Z' WHERE "checkId" = 'public-write'"#,
    ])
    .await?;
    let before = h.read(VERDICTS).await?;

    // None of it could be read: no issue ends, and each open one says so once.
    set_posture(
        &h,
        r#"{"publicRead": null, "publicWrite": null, "sharedWithExternal": null, "encryptedAtRest": null,
            "blockPublicAccess": null, "readWarnings": ["OneUptime may not call s3:GetBucketPolicy."]}"#,
    )
    .await?;
    for day in ["2026-12-18T08:00:00Z", "2026-12-19T08:00:00Z"] {
        let unread = evaluate_project(&h.deps, h.project, at(day)).await?;
        assert_eq!((unread.opened, unread.closed), (0, 0));
        assert_eq!(h.read(VERDICTS).await?, before);
    }
    let said = h
        .read(
            r#"SELECT issue."checkId" AS "check", feed."feedInfoInMarkdown" AS "line"
                 FROM "DataSecurityIssueFeed" feed
                 JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
                 WHERE feed."dataSecurityIssueFeedEventType" = 'CouldNotBeChecked'
                 ORDER BY issue."checkId""#,
        )
        .await?;
    assert_eq!(
        texts(&said, "check"),
        [
            "not-encrypted-at-rest",
            "public-access-not-blocked",
            "public-read",
            "shared-with-external-accounts"
        ]
    );
    for line in texts(&said, "line") {
        assert_eq!(
            line,
            "OneUptime could not check this again, so the issue stays as it is. \
             OneUptime may not call s3:GetBucketPolicy."
        );
    }

    // The problem is seen again, and then it could not be read again: that is said once more.
    set_posture(&h, r#"{"publicRead": true}"#).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-20T08:00:00Z")).await?;
    set_posture(&h, r#"{"publicRead": null}"#).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-21T08:00:00Z")).await?;
    let said = h
        .read(
            r#"SELECT feed."_id" FROM "DataSecurityIssueFeed" feed
                 JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
                 WHERE feed."dataSecurityIssueFeedEventType" = 'CouldNotBeChecked'
                   AND issue."checkId" = 'public-read'"#,
        )
        .await?;
    assert_eq!(said.len(), 2);

    // The store has no such settings at all: there is nothing to check any more.
    h.run(&[
        r#"UPDATE "DataStore" SET "posture" = "posture" - 'publicRead' - 'publicWrite' - 'sharedWithExternal'"#,
    ])
    .await?;
    let gone = evaluate_project(&h.deps, h.project, at("2026-12-22T08:00:00Z")).await?;
    assert_eq!((gone.opened, gone.closed), (0, 3));
    let issues = h.read(ISSUES).await?;
    for check in [
        "public-read",
        "public-write",
        "shared-with-external-accounts",
    ] {
        let ended = issue(&issues, check)?;
        assert_eq!(
            (&ended["status"], &ended["resolution"]),
            (&json!("Resolved"), &json!("NoLongerChecked")),
            "{check}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_secret_weighs_the_same_while_nobody_could_read_who_reaches_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = bucket(&h).await?;
    h.run(&[&format!(
        r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
           VALUES (1, '{{project}}', '{store}', 'c', 'private-key', 'deploy.pem', 'High', 1, '2026-12-16T07:00:00Z')"#
    )])
    .await?;
    for (day, posture, severity) in [
        (
            "2026-12-17T08:00:00Z",
            r#"{"publicRead": true}"#,
            "Critical",
        ),
        (
            "2026-12-18T08:00:00Z",
            r#"{"publicRead": null}"#,
            "Critical",
        ),
        ("2026-12-19T08:00:00Z", r#"{"publicRead": false}"#, "High"),
        ("2026-12-20T08:00:00Z", r#"{"publicRead": null}"#, "High"),
    ] {
        set_posture(&h, posture).await?;
        evaluate_project(&h.deps, h.project, at(day)).await?;
        let issues = h.read(ISSUES).await?;
        assert_eq!(
            issue(&issues, "secrets-stored")?["severity"],
            severity,
            "{posture}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn data_outside_its_regions_stays_an_issue_while_nobody_could_read_where_it_is() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    h.run(&[
        r#"INSERT INTO "DataSecurityResidencyRule" ("version", "projectId", "name", "dataCategories",
               "subjectCountries", "allowedRegions", "isEnabled")
           VALUES (1, '{project}', 'Cards stay in the US', '[]'::jsonb, '[]'::jsonb, '["us-*"]'::jsonb, true)"#,
    ])
    .await?;
    for (day, posture, expected) in [
        (
            "2026-12-17T08:00:00Z",
            r#"{"replicationRegions": ["eu-west-1"]}"#,
            "Open",
        ),
        (
            "2026-12-18T08:00:00Z",
            r#"{"replicationRegions": null}"#,
            "Open",
        ),
        // A copy it could name is in the US; where the others are, it could not tell.
        (
            "2026-12-19T08:00:00Z",
            r#"{"replicationRegions": ["us-west-2"], "factsReadInPart": ["replicationRegions"]}"#,
            "Open",
        ),
        (
            "2026-12-20T08:00:00Z",
            r#"{"replicationRegions": ["us-west-2"], "factsReadInPart": []}"#,
            "Resolved",
        ),
    ] {
        set_posture(&h, posture).await?;
        evaluate_project(&h.deps, h.project, at(day)).await?;
        let issues = h.read(ISSUES).await?;
        assert_eq!(
            issue(&issues, "residency-violation")?["status"],
            expected,
            "{posture}"
        );
    }
    Ok(())
}

/// The run that judges the project has read its checks when somebody turns one off, so the project
/// is judged once more when that run has ended.
#[tokio::test]
async fn a_check_turned_off_while_the_project_is_judged_is_taken_up_right_after() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    // What the new issues ask for beside.
    h.take_jobs().await?;
    let queue = PgJobQueue::new(h.pool.clone());
    let next = async || {
        queue
            .claim_next("Worker", "a-worker", Duration::from_secs(600))
            .await
    };

    queue_evaluation(&h.pool, h.project).await;
    let running = next().await?.ok_or("nothing judges the project")?;
    let check_setting = json!({
        "projectId": h.project,
        "checkId": "public-read",
        "isEnabled": false,
    });
    h.deps
        .service
        .create(
            find_table("DataSecurityCheckSetting").ok_or("no such table")?,
            check_setting.as_object().cloned().ok_or("not an object")?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert!(next().await?.is_none(), "two at a time");
    assert!(queue.ack(running.id, "a-worker").await?);

    let after = next().await?.ok_or("nothing takes the change up")?;
    assert_eq!(after.payload["jobName"], running.payload["jobName"]);
    let name = after.payload["jobName"].as_str().ok_or("no name")?;
    h.job(name, after.payload["data"].clone()).await?;
    let issues = h.read(ISSUES).await?;
    let public = issue(&issues, "public-read")?;
    assert_eq!(
        (&public["status"], &public["resolution"]),
        (&json!("Resolved"), &json!("NoLongerChecked"))
    );
    Ok(())
}

#[tokio::test]
async fn a_production_stores_copy_elsewhere_is_found_by_what_they_both_hold() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    // The same values, by their fingerprints, in a production store and in a development one.
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "environment",
               "sensitivityOverride", "fingerprints")
           SELECT 1, '{project}', name, name, 'PostgreSQL', environment, 'Restricted',
                  jsonb_build_object('email-address',
                    (SELECT jsonb_agg(n * 7919) FROM generate_series(1, 128) AS n))
           FROM (VALUES ('orders', 'Production'), ('orders-copy', 'Development')) AS stores(name, environment)"#,
    ])
    .await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let copies = h
        .read(r#"SELECT source."name" AS "from", destination."name" AS "to" FROM "DataSecurityFlow" flow
                 JOIN "DataStore" source ON source."_id" = flow."sourceDataStoreId"
                 JOIN "DataStore" destination ON destination."_id" = flow."destinationDataStoreId"
                 WHERE flow."kind" = 'Copy' AND flow."deletedAt" IS NULL"#)
        .await?;
    assert_eq!(
        copies,
        vec![json!({ "from": "orders", "to": "orders-copy" })]
    );
    let issues = h
        .read(
            r#"SELECT issue."evidence" FROM "DataSecurityIssue" issue
                 JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
                 WHERE store."name" = 'orders-copy' AND issue."evidence" LIKE '%orders%'"#,
        )
        .await?;
    assert_eq!(issues.len(), 1, "{issues:?}");
    Ok(())
}

#[tokio::test]
async fn a_held_notice_is_sent_about_the_issues_still_open() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = bucket(&h).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    assert!(h.mailbox.sent().is_empty(), "the store has no owner yet");
    let ada = h.member("ada@example.com").await?;
    h.run(&[&format!(
        r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
           VALUES (1, '{{project}}', '{ada}', '{store}', true)"#
    )])
    .await?;
    let ids = h
        .read(r#"SELECT "_id" FROM "DataSecurityIssue" WHERE "checkId" IN ('public-read', 'no-owner') ORDER BY "checkId""#)
        .await?;
    h.run(&[
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved' WHERE "checkId" = 'no-owner'"#,
    ])
    .await?;
    let notice = json!({
        "projectId": h.project.to_string(),
        "dataStoreId": store.to_string(),
        "issueIds": texts(&ids, "_id").join(","),
        "openedAt": "2026-12-17T08:00:00.000Z",
    });
    let said = h.job("DataSecurity:NotifyOwners", notice.clone()).await?;
    assert_eq!(said, format!("Emailed 1 owners of store {store}"));
    let sent = h.mailbox.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, "Data Security: 1 new issue on invoices");
    // A notice of issues no longer open has nothing to say.
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved'"#])
        .await?;
    let said = h.job("DataSecurity:NotifyOwners", notice).await?;
    assert_eq!(
        said,
        format!("The owners' email of store {store} has nothing to send")
    );
    assert_eq!(h.mailbox.sent().len(), 1);
    Ok(())
}

/// A store's name can be longer than what its risk is kept under.
#[tokio::test]
async fn what_security_operations_saw_on_a_store_counts_however_long_its_name_is() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h).await?;
    let key = format!("cloud:aws:Invoices-{}", "x".repeat(300));
    h.run(&[&format!(r#"UPDATE "DataStore" SET "storeKey" = '{key}'"#)])
        .await?;
    let detected = RiskFinding {
        project_id: h.project,
        entities: vec![("Data Store".to_string(), format!("data-store:{key}"))],
        observation: Observation {
            source_key: "rule:r1".to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Bucket policy changed".to_string(),
            severity: "High".to_string(),
            points: 50,
            seen_at: Utc::now(),
            ..Observation::default()
        },
    };
    let recorded = EntityRisk::new(h.deps.clone()).record(vec![detected]).await;
    assert_eq!(recorded.entities_updated, 1);

    h.evaluate(at("2026-12-17T08:00:00Z")).await?;
    let scored = h
        .read(
            r#"SELECT DISTINCT "riskFactors" @> '[{"points": 5,
                   "label": "Security Operations saw activity on it this week"}]' AS "seen"
               FROM "DataSecurityIssue""#,
        )
        .await?;
    assert_eq!(scored, [json!({ "seen": true })]);
    Ok(())
}
