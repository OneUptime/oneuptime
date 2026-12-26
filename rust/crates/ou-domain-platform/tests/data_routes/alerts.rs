//! What someone says about a data alert: kept, and acted on - a noise answer retunes the table
//! the alert is about and resolves the alert, on their behalf.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The ids of what [`data_alert`] makes.
struct Made {
    alert: Uuid,
    asset: Uuid,
    open: Uuid,
    resolved: Uuid,
}

/// A data alert of a late table, raised by a monitor that measures `metric`, on a table changed
/// five hours ago that usually changes every hour.
async fn data_alert(platform: &Platform, metric: &str) -> TestResult<Made> {
    let made = Made {
        alert: Uuid::new_v4(),
        asset: Uuid::new_v4(),
        open: Uuid::new_v4(),
        resolved: Uuid::new_v4(),
    };
    let Made {
        alert,
        asset,
        open,
        resolved,
    } = made;
    let (store, status, monitor, severity) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": { "metricMonitor": { "metricViewConfig": { "queryConfigs": [
            { "metricQueryData": { "filterData": { "metricName": metric } } }
        ] } } } }
    ] } });
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName",
                                            "name", "assetKind", "lastCollectedAt", "lastChangedAt", "updateIntervalInSeconds",
                                            "lateAt", "rowCountChangeTolerancePercent")
                   VALUES ('{asset}', 1, '{{project}}', '{store}', 'public.orders', 'public', 'orders', 'Table',
                           '2026-12-17T06:00:00Z', '2026-12-17T05:00:00Z', 3600, '2026-12-17T07:00:00Z', 70)"#
            ),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                   VALUES ('{status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId", "monitorSteps")
                   VALUES ('{monitor}', 1, '{{project}}', 'Orders on time', '{monitor}', 'Metrics', '{status}',
                           '{steps}')"#
            ),
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ('{open}', 1, '{{project}}', 'Identified', '#ff0000', 1, true, false, false),
                          ('{resolved}', 1, '{{project}}', 'Resolved', '#00ff00', 3, false, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "monitorId")
                   VALUES ('{alert}', 1, '{{project}}', 'orders is late', 'ALT-1', '{open}', '{severity}',
                           '{monitor}')"#
            ),
            &format!(
                r#"INSERT INTO "AlertStateTimeline" ("version", "projectId", "alertId", "alertStateId")
                   VALUES (1, '{{project}}', '{alert}', '{open}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("version", "projectId", "alertId", "dataAssetId", "dataStoreId")
                   VALUES (1, '{{project}}', '{alert}', '{asset}', '{store}')"#
            ),
        ])
        .await?;
    Ok(made)
}

/// What the alert keeps of what was said.
async fn kept(platform: &Platform, alert: Uuid) -> TestResult<Value> {
    Ok(platform
        .read(&format!(
            r#"SELECT "feedback", "feedbackByUserId", "isCauseConfirmed", "feedbackAt" IS NOT NULL AS "isDated"
               FROM "DataAlert" WHERE "alertId" = '{alert}'"#
        ))
        .await?
        .into_iter()
        .next()
        .unwrap_or_default())
}

/// The alert's moves after its first: state, why, by whom, whether its owners were told.
async fn moves(platform: &Platform, alert: Uuid) -> TestResult<Vec<Value>> {
    platform
        .read(&format!(
            r#"SELECT "alertStateId", "rootCause", "createdByUserId", "isOwnerNotified"
               FROM "AlertStateTimeline" WHERE "alertId" = '{alert}' AND "rootCause" IS NOT NULL
               ORDER BY "createdAt""#
        ))
        .await
}

/// The table's thresholds.
async fn thresholds(platform: &Platform, asset: Uuid) -> TestResult<Value> {
    Ok(platform
        .read(&format!(
            r#"SELECT "updateIntervalInSeconds", "rowCountChangeTolerancePercent",
                      to_char("lateAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS') AS "lateAt"
               FROM "DataAsset" WHERE "_id" = '{asset}'"#
        ))
        .await?
        .into_iter()
        .next()
        .unwrap_or_default())
}

#[tokio::test]
async fn not_an_issue_on_a_late_table_resolves_the_alert_and_learns_a_longer_rhythm() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let made = data_alert(&platform, "oneuptime.data.table.overdue_seconds").await?;
    let path = format!("/alerts/{}/feedback", made.alert);

    // Whether the likely cause was right is only kept.
    platform
        .ask(&ada, &path, json!({ "isCauseConfirmed": false }))
        .await?;
    assert_eq!(
        kept(&platform, made.alert).await?["isCauseConfirmed"],
        false
    );
    assert_eq!(moves(&platform, made.alert).await?, Vec::<Value>::new());

    let answer = platform
        .ask(&ada, &path, json!({ "feedback": "Not an Issue" }))
        .await?;
    assert_eq!(answer, json!({}));
    let ada_id = ada_user_id(&platform).await?;
    let said = kept(&platform, made.alert).await?;
    assert_eq!(
        (
            &said["feedback"],
            &said["feedbackByUserId"],
            &said["isCauseConfirmed"],
            &said["isDated"]
        ),
        (
            &json!("Not an Issue"),
            &json!(ada_id),
            &json!(false),
            &json!(true)
        )
    );
    // A usual interval half as long again, and the table late twice that after its last change.
    assert_eq!(
        thresholds(&platform, made.asset).await?,
        json!({ "updateIntervalInSeconds": 5400, "rowCountChangeTolerancePercent": 70,
                "lateAt": "2026-12-17T08:00:00" })
    );
    // Resolved as Ada, her owners told nothing.
    assert_eq!(
        moves(&platform, made.alert).await?,
        vec![json!({ "alertStateId": made.resolved.to_string(),
                     "rootCause": "Marked not an issue in Data Observability.",
                     "createdByUserId": ada_id, "isOwnerNotified": true })]
    );

    // Said again: kept, the rhythm learns again, the alert is not moved where it already is.
    platform
        .run(&[&format!(
            r#"UPDATE "Alert" SET "currentAlertStateId" = '{}' WHERE "_id" = '{}'"#,
            made.resolved, made.alert
        )])
        .await?;
    platform
        .ask(&ada, &path, json!({ "feedback": "Not an Issue" }))
        .await?;
    assert_eq!(
        thresholds(&platform, made.asset).await?["updateIntervalInSeconds"],
        8100
    );
    assert_eq!(moves(&platform, made.alert).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn expected_resolves_the_alert_and_changes_no_threshold() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("DataObservabilityMember").await?;
    let made = data_alert(&platform, "oneuptime.data.table.row_count_change_percent").await?;
    platform
        .ask(
            &ada,
            &format!("/alerts/{}/feedback", made.alert),
            json!({ "feedback": "Expected" }),
        )
        .await?;
    // One planned event: the next one like it is still raised.
    assert_eq!(
        thresholds(&platform, made.asset).await?,
        json!({ "updateIntervalInSeconds": 3600, "rowCountChangeTolerancePercent": 70,
                "lateAt": "2026-12-17T07:00:00" })
    );
    let moved = moves(&platform, made.alert).await?;
    assert_eq!(
        moved
            .iter()
            .map(|row| &row["rootCause"])
            .collect::<Vec<_>>(),
        vec![&json!("Marked expected in Data Observability.")]
    );
    Ok(())
}

#[tokio::test]
async fn useful_closes_nothing_and_not_an_issue_on_a_row_count_tolerates_more() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let made = data_alert(&platform, "oneuptime.data.table.row_count_change_percent").await?;
    let path = format!("/alerts/{}/feedback", made.alert);
    platform
        .ask(&ada, &path, json!({ "feedback": "Useful" }))
        .await?;
    assert_eq!(kept(&platform, made.alert).await?["feedback"], "Useful");
    assert_eq!(moves(&platform, made.alert).await?, Vec::<Value>::new());
    assert_eq!(
        thresholds(&platform, made.asset).await?["rowCountChangeTolerancePercent"],
        70
    );
    platform
        .ask(&ada, &path, json!({ "feedback": "Not an Issue" }))
        .await?;
    // A row-count change is tolerated a step further; the rhythm stays.
    assert_eq!(
        thresholds(&platform, made.asset).await?,
        json!({ "updateIntervalInSeconds": 3600, "rowCountChangeTolerancePercent": 85,
                "lateAt": "2026-12-17T07:00:00" })
    );
    assert_eq!(moves(&platform, made.alert).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn feedback_is_refused_in_nodes_words() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let viewer = platform.member("Viewer").await?;
    let made = data_alert(&platform, "oneuptime.data.table.overdue_seconds").await?;
    let path = format!("/alerts/{}/feedback", made.alert);
    for (path, body, why) in [
        (
            path.clone(),
            json!({ "feedback": "not an issue" }),
            "Say the alert was useful, expected, or not an issue.",
        ),
        (
            format!("/alerts/{}/feedback", Uuid::new_v4()),
            json!({ "feedback": "Useful" }),
            "This is not a data alert.",
        ),
        (
            "/alerts/nope/feedback".to_string(),
            json!({ "feedback": "Useful" }),
            "Not found.",
        ),
    ] {
        let (status, answer) = platform.post(&ada, &path, body).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, refused(why)),
            "{path}"
        );
    }
    // Reading Data Observability is not enough to answer for an alert.
    let (status, _) = platform
        .post(&viewer, &path, json!({ "feedback": "Useful" }))
        .await?;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(kept(&platform, made.alert).await?["feedback"], Value::Null);
    Ok(())
}

/// The user Ada is: the only one the test made.
async fn ada_user_id(platform: &Platform) -> TestResult<String> {
    let users = platform
        .read(r#"SELECT "_id"::text AS "id" FROM "User""#)
        .await?;
    assert_eq!(users.len(), 1);
    Ok(users
        .first()
        .and_then(|user| user["id"].as_str())
        .unwrap_or_default()
        .to_string())
}
