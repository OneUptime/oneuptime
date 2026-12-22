//! `DataSecurityCheckSetting` and `DataSecurityResidencyRule`: refused in Node's words unless
//! they name what Data Security knows, stored tidied, and each change queues the project's
//! evaluation - one per project, keyed as Node keys it.

use crate::support::{admin, refusal, text, Harness, TestResult, PROJECT};
use serde_json::{json, Value};

/// The evaluation of the project, as it waits on the queue.
async fn assert_evaluation_queued(h: &Harness) -> TestResult {
    let jobs = h.jobs().await?;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let (key, payload, wait) = &jobs[0];
    assert_eq!(
        key.as_deref(),
        Some(format!("data-security-evaluate-{PROJECT}").as_str())
    );
    assert_eq!(payload["jobName"], "DataSecurity:EvaluateProject");
    assert_eq!(payload["isScheduledRun"], false);
    assert_eq!(payload["data"], json!({"projectId": PROJECT}));
    assert!(wait.abs() < 1.0, "{wait}");
    h.clear_jobs().await
}

#[tokio::test]
async fn a_check_setting_names_a_check_and_a_severity_and_queues_an_evaluation() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataSecurityCheckSetting";
    for (data, expected) in [
        (
            json!({"checkId": "no-such-check", "isEnabled": false}),
            "Choose one of Data Security's checks.",
        ),
        (
            json!({"checkId": "public-read", "severityOverride": "Severe"}),
            "Choose a severity: Critical, High, Medium or Low.",
        ),
    ] {
        assert_eq!(refusal(h.create(TABLE, data, &admin()).await), expected);
    }
    assert_eq!(h.count(TABLE).await?, 0);
    assert!(h.jobs().await?.is_empty());
    let id = h
        .create(
            TABLE,
            json!({"checkId": "no-backups", "severityOverride": "Low"}),
            &admin(),
        )
        .await?;
    assert_eq!(
        text(&h.row(TABLE, &id).await?, "severityOverride"),
        Some("Low")
    );
    assert_evaluation_queued(&h).await?;
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"severityOverride": "low"}), &admin())
                .await
        ),
        "Choose a severity: Critical, High, Medium or Low."
    );
    assert!(h.jobs().await?.is_empty());
    // An empty severity puts the check's own back.
    h.update(TABLE, &id, json!({"severityOverride": ""}), &admin())
        .await?;
    assert_eq!(h.row(TABLE, &id).await?["severityOverride"], Value::Null);
    assert_evaluation_queued(&h).await?;
    // Removed, the check is as it ships, and the project is evaluated with it.
    assert_eq!(h.delete(TABLE, &id, &admin()).await?, 1);
    assert_evaluation_queued(&h).await?;
    Ok(())
}

#[tokio::test]
async fn a_residency_rule_is_stored_tidied_and_queues_an_evaluation() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataSecurityResidencyRule";
    for (data, expected) in [
        (
            json!({"name": "  ", "allowedRegions": ["eu-*"]}),
            "Give the rule a name.".to_string(),
        ),
        (
            json!({"name": "EU only", "allowedRegions": []}),
            "Name at least one region the data may live in.".to_string(),
        ),
        (
            json!({"name": "EU only", "allowedRegions": ["eu west"]}),
            "\"eu west\" is not a region. Write regions as their cloud names them, such as eu-west-1, europe-west4 or westeurope; * matches any characters.".to_string(),
        ),
        (
            json!({"name": "EU only", "allowedRegions": ["eu-*"], "dataCategories": ["Medical"]}),
            "\"Medical\" is not a data category Data Security knows.".to_string(),
        ),
        (
            json!({"name": "EU only", "allowedRegions": ["eu-*"], "subjectCountries": ["Germany"]}),
            "\"Germany\" is not a two-letter country code, such as DE or IN.".to_string(),
        ),
    ] {
        assert_eq!(refusal(h.create(TABLE, data, &admin()).await), expected);
    }
    assert_eq!(h.count(TABLE).await?, 0);
    let id = h
        .create(
            TABLE,
            json!({
                "name": "  EU only ",
                "allowedRegions": [" EU-West-1 ", "europe-*", "westeurope"],
                "dataCategories": ["Health", "Financial", "Health"],
                "subjectCountries": [" de", "fr"],
            }),
            &admin(),
        )
        .await?;
    let row = h.row(TABLE, &id).await?;
    assert_eq!(text(&row, "name"), Some("EU only"));
    assert_eq!(
        row["allowedRegions"],
        json!(["eu-west-1", "europe-*", "westeurope"])
    );
    assert_eq!(row["dataCategories"], json!(["Health", "Financial"]));
    assert_eq!(row["subjectCountries"], json!(["DE", "FR"]));
    assert_evaluation_queued(&h).await?;
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"allowedRegions": null}), &admin())
                .await
        ),
        "Name at least one region the data may live in."
    );
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"dataCategories": "Health"}), &admin())
                .await
        ),
        "Data categories must be a list."
    );
    assert!(h.jobs().await?.is_empty());
    h.update(
        TABLE,
        &id,
        json!({"dataCategories": null, "subjectCountries": ["in", "IN"]}),
        &admin(),
    )
    .await?;
    let row = h.row(TABLE, &id).await?;
    assert_eq!(row["dataCategories"], json!([]));
    assert_eq!(row["subjectCountries"], json!(["IN", "IN"]));
    assert_eq!(
        row["allowedRegions"],
        json!(["eu-west-1", "europe-*", "westeurope"])
    );
    assert_evaluation_queued(&h).await?;
    Ok(())
}
