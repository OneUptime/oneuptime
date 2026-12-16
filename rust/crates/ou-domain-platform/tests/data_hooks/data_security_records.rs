//! `DataStoreFinding`, `DataSecurityCustomDataType` and `DataSecurityComplianceSetting`: a
//! person's review of a finding is written as Node writes it and queues the project's
//! evaluation; a custom data type's pattern is held to what the scanner can run; a compliance
//! setting names a resource of the project and what its framework has, says who turned it off,
//! and makes the cluster's compliance summary due.

use crate::support::{
    admin, new_id, oneuptime, refusal, text, Harness, TestResult, ADA, OTHER_PROJECT, PROJECT,
};
use serde_json::{json, Value};

/// The jobs queued since the last look: each one's name, key and wait in seconds, cleared.
async fn jobs_queued(h: &Harness) -> TestResult<Vec<(String, String, f64)>> {
    let jobs = h
        .jobs()
        .await?
        .into_iter()
        .map(|(key, payload, wait)| {
            (
                payload["jobName"].as_str().unwrap_or_default().to_string(),
                key.unwrap_or_default(),
                wait,
            )
        })
        .collect();
    h.clear_jobs().await?;
    Ok(jobs)
}

#[tokio::test]
async fn a_persons_review_of_a_finding_is_written_as_theirs_and_queues_the_evaluation() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const FINDINGS: &str = "DataStoreFinding";
    let (store, finding) = (new_id(), new_id());
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Orders', $1, 'PostgreSQL')"#,
        &[&store, PROJECT],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "location", "confidence", "isConfirmedByAi", "updatedAt")
           VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'orders.email', 'email', 'orders.email', 'Low', TRUE, '2026-01-05T10:00:00Z')"#,
        &[&finding, PROJECT, &store],
    )
    .await?;
    // OneUptime never marks a finding not sensitive on its own.
    assert_eq!(
        refusal(
            h.update(FINDINGS, &finding, json!({"isSuppressed": true}), &oneuptime())
                .await
        ),
        "Only a person can mark a finding as not sensitive, with their reason. OneUptime and OneUptime AI never do it on their own."
    );
    assert_eq!(
        h.row(FINDINGS, &finding).await?["isSuppressed"],
        json!(false)
    );
    // A person confirms it: High, decided now, theirs.
    h.update(FINDINGS, &finding, json!({"isConfirmed": true}), &admin())
        .await?;
    let row = h.row(FINDINGS, &finding).await?;
    assert_eq!(text(&row, "confidence"), Some("High"));
    assert!(!row["decidedAt"].is_null());
    assert_eq!(row["isConfirmedByAi"], json!(false));
    assert_ne!(text(&row, "updatedAt"), Some("2026-01-05T10:00:00+00:00"));
    let evaluation = (
        "DataSecurity:EvaluateProject".to_string(),
        format!("data-security-evaluate-{PROJECT}"),
    );
    let queued = jobs_queued(&h).await?;
    assert_eq!(
        queued
            .iter()
            .map(|(name, key, _)| (name.clone(), key.clone()))
            .collect::<Vec<_>>(),
        vec![evaluation.clone()]
    );
    // Taken back: Low, and no decision.
    h.update(FINDINGS, &finding, json!({"isConfirmed": false}), &admin())
        .await?;
    let row = h.row(FINDINGS, &finding).await?;
    assert_eq!(text(&row, "confidence"), Some("Low"));
    assert_eq!(row["decidedAt"], Value::Null);
    jobs_queued(&h).await?;
    // Marked not sensitive: decided, and the scans' tuning queued a few minutes on.
    h.update(
        FINDINGS,
        &finding,
        json!({"isSuppressed": true, "suppressedReason": "Test data"}),
        &admin(),
    )
    .await?;
    let row = h.row(FINDINGS, &finding).await?;
    assert!(!row["decidedAt"].is_null());
    assert_eq!(text(&row, "confidence"), Some("Low"));
    let queued = jobs_queued(&h).await?;
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert_eq!((queued[0].0.clone(), queued[0].1.clone()), evaluation);
    assert_eq!(queued[1].0, "DataSecurity:TuneScans");
    assert_eq!(queued[1].1, format!("data-security-tune-scans-{PROJECT}"));
    assert!((queued[1].2 - 180.0).abs() < 2.0, "{queued:?}");
    // Sensitive again: its reason goes.
    h.update(FINDINGS, &finding, json!({"isSuppressed": false}), &admin())
        .await?;
    let row = h.row(FINDINGS, &finding).await?;
    assert_eq!(row["suppressedReason"], Value::Null);
    assert_eq!(row["decidedAt"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_custom_data_type_is_held_to_what_the_scanner_can_run() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TYPES: &str = "DataSecurityCustomDataType";
    let base = json!({"name": "Employee ID", "category": "Contact and identity", "sensitivity": "Internal"});
    let with = |extra: Value| {
        let mut data = base.clone();
        if let (Some(data), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
            data.extend(extra.clone());
        }
        data
    };
    for (data, expected) in [
        (with(json!({"name": "  ", "pattern": "EMP-\\d{6}"})), "Give the data type a name."),
        (with(json!({"category": "Medical", "pattern": "EMP-\\d{6}"})), "Choose the data type's category."),
        (
            with(json!({"validator": "Crc32", "pattern": "EMP-\\d{6}"})),
            "Choose a checksum: None, Luhn, Mod97 or Verhoeff.",
        ),
        (with(json!({})), "Enter a pattern, or field names the data type is found by."),
        (
            with(json!({"pattern": "(EMP"})),
            "The pattern is not a valid regular expression: Unterminated group.",
        ),
        (
            with(json!({"pattern": "(\\d)\\1"})),
            "This pattern refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.",
        ),
        (
            with(json!({"pattern": "\\d{0,6000}"})),
            "This pattern is too large to run. Shorten it, or repeat its parts fewer times.",
        ),
        (
            with(json!({"pattern": "EMP-\\d*|"})),
            "The pattern matches empty text, so it would match everywhere. Make every part of it match at least one character.",
        ),
    ] {
        assert_eq!(refusal(h.create(TYPES, data, &admin()).await), expected);
    }
    assert_eq!(h.count(TYPES).await?, 0);
    assert!(jobs_queued(&h).await?.is_empty());
    // Field names alone find it; its words are kept tidy.
    let id = h
        .create(
            TYPES,
            with(json!({"nameHints": [" Employee_ID ", "employee_id", ""], "keywords": ["Badge"]})),
            &admin(),
        )
        .await?;
    let row = h.row(TYPES, &id).await?;
    assert_eq!(row["nameHints"], json!(["employee_id"]));
    assert_eq!(row["keywords"], json!(["badge"]));
    let queued = jobs_queued(&h).await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].0, "DataSecurity:EvaluateProject");
    // Without its field names it needs a pattern; a pattern it can run is saved.
    assert_eq!(
        refusal(
            h.update(TYPES, &id, json!({"nameHints": []}), &admin())
                .await
        ),
        "Enter a pattern, or field names the data type is found by."
    );
    assert_eq!(
        refusal(
            h.update(TYPES, &id, json!({"pattern": "[EMP"}), &admin())
                .await
        ),
        "The pattern is not a valid regular expression: Unterminated character class."
    );
    assert!(jobs_queued(&h).await?.is_empty());
    h.update(
        TYPES,
        &id,
        json!({"pattern": "EMP-\\d{6}", "nameHints": []}),
        &admin(),
    )
    .await?;
    let row = h.row(TYPES, &id).await?;
    assert_eq!(text(&row, "pattern"), Some("EMP-\\d{6}"));
    assert_eq!(jobs_queued(&h).await?.len(), 1);
    Ok(())
}

/// Puts the cluster's compliance summary's due time far back, to see it made due.
async fn set_summary_due_long_ago(h: &Harness, cluster: &str) -> TestResult {
    h.exec(
        r#"UPDATE "KubernetesCluster" SET "complianceSummaryDueAt" = '2000-01-01T00:00:00Z' WHERE "_id" = $1::uuid"#,
        &[cluster],
    )
    .await
}

/// Whether the cluster's compliance summary was made due just now.
async fn is_summary_due_now(h: &Harness, cluster: &str) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT "complianceSummaryDueAt" > NOW() - INTERVAL '10 minutes' FROM "KubernetesCluster" WHERE "_id" = $1::uuid"#,
    )
    .bind(cluster)
    .fetch_one(&h.pool)
    .await?)
}

/// A Kubernetes cluster of `project`; its id.
async fn cluster(h: &Harness, project: &str) -> TestResult<String> {
    let id = new_id();
    h.exec(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier") VALUES ($1::uuid, 1, $2::uuid, $1, $1, $1)"#,
        &[&id, project],
    )
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_compliance_setting_names_what_it_turns_off_and_who_turned_it_off() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const SETTINGS: &str = "DataSecurityComplianceSetting";
    let ours = cluster(&h, PROJECT).await?;
    let theirs = cluster(&h, OTHER_PROJECT).await?;
    set_summary_due_long_ago(&h, &ours).await?;
    set_summary_due_long_ago(&h, &theirs).await?;
    let setting = |extra: Value| {
        let mut data =
            json!({"resourceType": "KubernetesCluster", "resourceId": ours, "isEnabled": false});
        if let (Some(data), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
            data.extend(extra.clone());
        }
        data
    };
    for (data, expected) in [
        (
            setting(json!({"resourceType": "Host", "framework": "GDPR"})),
            "Choose a resource: a Kubernetes cluster, a Docker or Podman host, a database, a cloud resource or a service.".to_string(),
        ),
        (
            setting(json!({"framework": "FedRAMP"})),
            "Choose one of the frameworks the Compliance pages score.".to_string(),
        ),
        (
            setting(json!({"resourceType": "DockerHost", "framework": "PSS Baseline"})),
            "PSS Baseline scores a Kubernetes cluster. Choose a Kubernetes cluster for this setting.".to_string(),
        ),
        (
            setting(json!({"framework": "GDPR", "requirement": "3.4.1"})),
            "3.4.1 is not a requirement of GDPR. Choose one of its requirements, or none for the whole framework.".to_string(),
        ),
        (
            setting(json!({"framework": "CIS Kubernetes", "requirement": "5.1.6"})),
            "5.1.6 is not a control CIS Kubernetes is scored on. Choose one of its controls, or none for the whole framework.".to_string(),
        ),
        (
            setting(json!({"framework": "GDPR", "namespace": "shop"})),
            "Only a Kubernetes cluster's own frameworks can be turned off for one namespace. Leave the namespace empty.".to_string(),
        ),
        (
            setting(json!({"framework": "PSS Restricted", "objectKind": "Deployment", "objectName": "api", "namespace": "shop"})),
            "Say why this finding is accepted. The reason is kept with it, for whoever reviews it.".to_string(),
        ),
        (
            setting(json!({"framework": "GDPR", "expiresAt": "2099-01-01T00:00:00Z"})),
            "Only an accepted finding expires. Leave the expiry empty.".to_string(),
        ),
        (
            setting(json!({"framework": "GDPR", "resourceId": theirs})),
            "This resource is not in this project. Choose one of the project's resources.".to_string(),
        ),
    ] {
        assert_eq!(refusal(h.create(SETTINGS, data, &admin()).await), expected);
    }
    assert_eq!(
        refusal(
            h.create(
                SETTINGS,
                setting(json!({"framework": "GDPR", "isEnabled": true, "turnedOffAt": "2026-01-01T00:00:00Z"})),
                &admin(),
            )
            .await
        ),
        "User is not allowed to create on turnedOffAt column of Compliance Setting. No permission allows it: the column is set by the server, not by a request."
    );
    assert_eq!(h.count(SETTINGS).await?, 0);
    // Made off: turned off now, by whoever made it, and the cluster's summary due.
    let gdpr = h
        .create(
            SETTINGS,
            setting(json!({"framework": "GDPR", "requirement": " Art. 32 "})),
            &admin(),
        )
        .await?;
    let row = h.row(SETTINGS, &gdpr).await?;
    assert_eq!(text(&row, "requirement"), Some("Art. 32"));
    assert_eq!(row["namespace"], Value::Null);
    assert!(!row["turnedOffAt"].is_null());
    assert_eq!(text(&row, "turnedOffByUserId"), Some(ADA));
    assert!(is_summary_due_now(&h, &ours).await?);
    assert_eq!(
        refusal(
            h.create(
                SETTINGS,
                setting(json!({"framework": "GDPR", "requirement": "Art. 32"})),
                &admin()
            )
            .await
        ),
        "This resource already has a setting for this. Change that setting instead."
    );
    // An accepted finding, with its reason, its object as a finding names it.
    let accepted = h
        .create(
            SETTINGS,
            setting(json!({
                "framework": "PSS Restricted",
                "requirement": "Privilege Escalation",
                "objectKind": " Deployment ",
                "objectName": "api",
                "namespace": "shop",
                "note": "  Vendor image, fixed upstream in 2.4  ",
                "expiresAt": "2099-01-01T00:00:00Z",
            })),
            &admin(),
        )
        .await?;
    let row = h.row(SETTINGS, &accepted).await?;
    assert_eq!(text(&row, "objectKind"), Some("Deployment"));
    assert_eq!(
        text(&row, "note"),
        Some("Vendor image, fixed upstream in 2.4")
    );
    assert_eq!(text(&row, "namespace"), Some("shop"));
    assert_eq!(
        refusal(
            h.update(SETTINGS, &accepted, json!({"note": " "}), &admin())
                .await
        ),
        "An accepted finding keeps its reason. Write why it is accepted, or revoke it."
    );
    assert_eq!(
        refusal(
            h.update(
                SETTINGS,
                &gdpr,
                json!({"expiresAt": "2099-01-01T00:00:00Z"}),
                &admin()
            )
            .await
        ),
        "Only an accepted finding expires. Leave the expiry empty."
    );
    assert_eq!(
        refusal(
            h.update(
                SETTINGS,
                &accepted,
                json!({"expiresAt": "2001-01-01T00:00:00Z"}),
                &admin()
            )
            .await
        ),
        "Choose an expiry still to come, or none to keep the finding accepted until it is revoked."
    );
    // Turned on again: nobody turned it off; the summary due again.
    set_summary_due_long_ago(&h, &ours).await?;
    h.update(SETTINGS, &gdpr, json!({"isEnabled": true}), &admin())
        .await?;
    let row = h.row(SETTINGS, &gdpr).await?;
    assert_eq!(row["turnedOffAt"], Value::Null);
    assert_eq!(row["turnedOffByUserId"], Value::Null);
    assert!(is_summary_due_now(&h, &ours).await?);
    // Off again: who and when again.
    h.update(SETTINGS, &gdpr, json!({"isEnabled": false}), &admin())
        .await?;
    let row = h.row(SETTINGS, &gdpr).await?;
    assert!(!row["turnedOffAt"].is_null());
    assert_eq!(text(&row, "turnedOffByUserId"), Some(ADA));
    // Removed: the summary due again.
    set_summary_due_long_ago(&h, &ours).await?;
    assert_eq!(h.delete(SETTINGS, &gdpr, &admin()).await?, 1);
    assert!(is_summary_due_now(&h, &ours).await?);
    assert!(!is_summary_due_now(&h, &theirs).await?);
    Ok(())
}
