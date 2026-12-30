//! Dismissing what needs someone (#14495): the Issues page, the Overview, the header's count and
//! Home leave a dismissed issue out for as long as the same problem goes on, and tell of it again
//! once it is restored, or once it was put right and happens again.

use crate::common::TestResult;
use crate::support::{refused, Caller, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Every kind of issue, worst first, as they are listed, with what became of the record of each
/// since it was dismissed five days ago: something that is the same problem still, and something
/// that ends it and begins another. `{record}` stands for the record.
const KINDS: [(&str, &str, &str); 10] = [
    (
        "Collection Failed",
        r#"UPDATE "DataStore" SET "tableHealthAttemptedAt" = now(), "tableHealthMessage" = 'timed out'
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataStore" SET "tableHealthCollectedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Pipeline Failed",
        r#"UPDATE "DataPipeline" SET "lastRunStartedAt" = now(), "lastFailureAt" = now()
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataPipeline" SET "lastSuccessAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Pipeline Stopped",
        r#"UPDATE "DataPipeline" SET "lastRunStartedAt" = now(), "circuitBreakerCheckedAt" = now()
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataPipeline" SET "circuitBreakerStoppedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Check Failing",
        r#"UPDATE "DataCheck" SET "lastRunAt" = now(), "lastValue" = 12 WHERE "_id" = '{record}'"#,
        // The alert of before was resolved: another one is open.
        r#"INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId", "alertSeverityId",
                                "monitorId", "createdAt")
           SELECT 1, told."projectId", told."title", told."currentAlertStateId", told."alertSeverityId",
                  told."monitorId", now() - interval '2 days'
           FROM "Alert" told
           JOIN "DataCheck" checked ON checked."monitorId" = told."monitorId"
           WHERE checked."_id" = '{record}'"#,
    ),
    (
        "Reconciliation Drifted",
        r#"UPDATE "DataReconciliation" SET "comparedAt" = now() WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataReconciliation" SET "statusChangedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Data Product Late",
        r#"UPDATE "DataProduct" SET "dataAsOf" = now() - interval '1 day' WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataProduct" SET "statusChangedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Table Late",
        r#"UPDATE "DataAsset" SET "lastCollectedAt" = now(), "lateAt" = now() - interval '1 day'
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataAsset" SET "lastChangedAt" = now() - interval '2 days' WHERE "_id" = '{record}'"#,
    ),
    (
        "Pipeline Late",
        r#"UPDATE "DataPipeline" SET "lateAt" = now() - interval '1 day' WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataPipeline" SET "lastRunStartedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Check Could Not Run",
        r#"UPDATE "DataCheck" SET "lastRunAt" = now(), "lastRunMessage" = 'permission denied'
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataCheck" SET "healthChangedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
    (
        "Reconciliation Could Not Run",
        r#"UPDATE "DataReconciliation" SET "comparedAt" = now(), "statusMessage" = 'timed out'
           WHERE "_id" = '{record}'"#,
        r#"UPDATE "DataReconciliation" SET "statusChangedAt" = now() - interval '2 days'
           WHERE "_id" = '{record}'"#,
    ),
];

/// One issue of each kind, all since ten days ago: the record each is about, by kind.
struct Issues(BTreeMap<&'static str, Uuid>);

impl Issues {
    async fn new(platform: &Platform) -> TestResult<Self> {
        let of = Self(
            KINDS
                .iter()
                .map(|(kind, ..)| (*kind, Uuid::new_v4()))
                .collect(),
        );
        let id = |kind: &str| of.record(kind);
        let [monitor, status, open, severity] = [(); 4].map(|()| Uuid::new_v4());
        let since = "now() - interval '10 days'";
        platform
            .run(&[
                &format!(
                    r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                                "connectionString", "tableHealthStatus", "tableHealthCollectedAt")
                       VALUES ('{}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL', 'kept', 'Failed', {since})"#,
                    id("Collection Failed")
                ),
                &format!(
                    r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName",
                                                "assetKey", "name", "lastChangedAt", "updateIntervalInSeconds",
                                                "lateAt", "isDropped")
                       VALUES ('{}', 1, '{{project}}', '{}', 'Shop', 'public.orders', 'orders', {since}, 3600,
                               now() - interval '9 days', false)"#,
                    id("Table Late"),
                    id("Collection Failed")
                ),
                &format!(
                    r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName",
                                                   "pipelineKey", "lastRunState", "lastRunStartedAt",
                                                   "lastSuccessAt", "expectedRunIntervalInSeconds", "lateAt",
                                                   "circuitBreakerStoppedAt")
                       VALUES ('{}', 1, '{{project}}', 'airflow', 'failed', 'airflow/failed', 'FAIL', {since},
                               now() - interval '11 days', NULL, NULL, NULL),
                              ('{}', 1, '{{project}}', 'airflow', 'stopped', 'airflow/stopped', 'COMPLETE', {since},
                               {since}, NULL, NULL, {since}),
                              ('{}', 1, '{{project}}', 'airflow', 'late', 'airflow/late', 'COMPLETE', {since},
                               {since}, 3600, now() - interval '9 days', NULL)"#,
                    id("Pipeline Failed"),
                    id("Pipeline Stopped"),
                    id("Pipeline Late")
                ),
                &format!(
                    r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                        VALUES ('{status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
                ),
                &format!(
                    r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                              "currentMonitorStatusId")
                       VALUES ('{monitor}', 1, '{{project}}', 'Orders not null', '{monitor}', 'Metrics', '{status}')"#
                ),
                &format!(
                    r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                                  "isCreatedState", "isAcknowledgedState", "isResolvedState")
                        VALUES ('{open}', 1, '{{project}}', 'Identified', '#ff0000', 1, true, false, false)"##
                ),
                &format!(
                    r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                        VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
                ),
                &format!(
                    r#"INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId",
                                            "alertSeverityId", "monitorId", "createdAt")
                       VALUES (1, '{{project}}', 'Orders have no customer', '{open}', '{severity}', '{monitor}',
                               {since})"#
                ),
                &format!(
                    r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId", "name",
                                                "checkType", "monitorId", "lastRunAt", "lastRunStatus", "health",
                                                "healthChangedAt")
                       VALUES ('{failing}', 1, '{{project}}', '{store}', '{table}', 'orders_not_null', 'Null Count',
                               '{monitor}', {since}, 'Ran', 'Failing', {since}),
                              ('{could_not_run}', 1, '{{project}}', '{store}', '{table}', 'row_count', 'Row Count',
                               NULL, {since}, 'Failed', 'Could Not Run', {since})"#,
                    failing = id("Check Failing"),
                    could_not_run = id("Check Could Not Run"),
                    store = id("Collection Failed"),
                    table = id("Table Late"),
                ),
                &format!(
                    r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "status", "statusChangedAt")
                       VALUES ('{}', 1, '{{project}}', 'Revenue', 'Late', {since})"#,
                    id("Data Product Late")
                ),
                &format!(
                    r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "sourceMeasure",
                                                         "targetMeasure", "tolerance", "toleranceType", "status",
                                                         "statusChangedAt")
                       VALUES ('{}', 1, '{{project}}', 'Orders', '{{}}', '{{}}', 1, 'Percent', 'Drifted', {since}),
                              ('{}', 1, '{{project}}', 'Refunds', '{{}}', '{{}}', 1, 'Percent', 'Failed', {since})"#,
                    id("Reconciliation Drifted"),
                    id("Reconciliation Could Not Run")
                ),
            ])
            .await?;
        Ok(of)
    }

    fn record(&self, kind: &str) -> Uuid {
        self.0.get(kind).copied().unwrap_or_default()
    }

    /// The issue of this kind, as a request names it.
    fn id(&self, kind: &str) -> String {
        format!("{kind}:{}", self.record(kind))
    }

    fn ids(&self, kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| self.id(kind)).collect()
    }

    /// Every issue, worst first.
    fn all(&self) -> Vec<String> {
        KINDS.iter().map(|(kind, ..)| self.id(kind)).collect()
    }
}

/// What a request to dismiss or restore issues did to each.
async fn change(
    platform: &Platform,
    caller: &Caller,
    path: &str,
    ids: &[String],
) -> TestResult<Vec<String>> {
    let body = json!({ "issueIds": ids });
    let answer = platform
        .ask(caller, &format!("/issues/{path}"), body)
        .await?;
    Ok(ids
        .iter()
        .map(|id| answer["outcomes"][id].as_str().unwrap_or("-").to_string())
        .collect())
}

fn ids_of(items: &Value) -> Vec<String> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item["id"].as_str().unwrap_or("-").to_string())
        .collect()
}

/// The issues a caller is told of, worst first: the Issues page, the Overview, the header's count
/// and Home agree.
async fn told(platform: &Platform, caller: &Caller) -> TestResult<Vec<String>> {
    let page = platform
        .ask(caller, "/issues", json!({ "limit": 100 }))
        .await?;
    let ids = ids_of(&page["items"]);
    assert_eq!(page["count"], ids.len());
    assert_eq!(page["totalCount"], ids.len());
    let overview = platform.ask(caller, "/overview", json!({})).await?;
    assert_eq!(ids_of(&overview["attention"]), ids);
    assert_eq!(overview["attentionCount"], ids.len());
    let header = platform.ask(caller, "/attention/count", json!({})).await?;
    assert_eq!(header["count"], ids.len(), "the header");
    let signals = json!({ "signals": ["openDataObservabilityIssues"] });
    let (status, home) = platform
        .post_api(caller, "/dashboard/home-overview", signals)
        .await?;
    let home = &home["openDataObservabilityIssues"];
    assert_eq!(
        (status, &home["count"]),
        (StatusCode::OK, &json!(ids.len()))
    );
    let kinds: Vec<&str> = home["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    let first: Vec<&str> = ids
        .iter()
        .take(5)
        .filter_map(|id| id.split(':').next())
        .collect();
    assert_eq!(kinds, first, "Home");
    Ok(ids)
}

#[tokio::test]
async fn a_dismissed_issue_is_hidden_from_everyone_until_somebody_restores_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = Issues::new(&platform).await?;
    let ada = platform.member("ProjectMember").await?;
    let viewer = platform.member("DataObservabilityViewer").await?;
    assert_eq!(told(&platform, &viewer).await?, of.all());

    let two = of.ids(&["Check Failing", "Table Late"]);
    assert_eq!(
        change(&platform, &ada, "dismiss", &two).await?,
        ["Changed", "Changed"]
    );
    let mut others = of.all();
    others.retain(|id| !two.contains(id));
    assert_eq!(told(&platform, &viewer).await?, others);
    assert_eq!(told(&platform, &ada).await?, others);

    // They are kept apart, with who dismissed them, and filtered as the others are.
    let dismissed = |body: Value| platform.ask(&viewer, "/issues", body);
    let page = dismissed(json!({ "isDismissed": true })).await?;
    assert_eq!(ids_of(&page["items"]), two);
    assert_eq!(page["items"][0]["dismissal"]["by"], "Ada");
    assert!(page["items"][0]["dismissal"]["at"].is_string());
    // The alert about it is open as before.
    assert_eq!(
        page["items"][0]["alert"]["title"],
        "Orders have no customer"
    );
    assert_eq!(
        (&page["totalCount"], &page["dismissedCount"]),
        (&json!(2), &json!(2))
    );
    let tables = dismissed(json!({ "isDismissed": true, "kinds": ["Table Late"] })).await?;
    assert_eq!(ids_of(&tables["items"]), of.ids(&["Table Late"]));
    assert_eq!(dismissed(json!({})).await?["dismissedCount"], 2);
    let overview = platform.ask(&viewer, "/overview", json!({})).await?;
    assert_eq!(overview["dismissedAttentionCount"], 2);
    // A check that fails is a fact, whoever looked at it.
    assert_eq!(overview["failingCheckCount"], 1);
    assert_eq!(overview["lateAssetCount"], 1);

    // Each is a record of its own, for which the audit log names who made it.
    let kept = platform
        .read(
            r#"SELECT "recommendationType", "recommendationId", "resourceType", "resourceId",
                      "createdByUserId" IS NOT NULL AS "by"
               FROM "RecommendationDismissal" WHERE "projectId" = '{project}'
               ORDER BY "recommendationId""#,
        )
        .await?;
    assert_eq!(
        kept[0],
        json!({
            "recommendationType": "DataIssue", "recommendationId": "Check Failing",
            "resourceType": "DataCheck", "resourceId": of.record("Check Failing"), "by": true
        })
    );
    let written = |of: Vec<(ou_db_pg::AuditEvent, serde_json::Map<String, Value>)>| {
        of.into_iter()
            .filter(|(event, _)| event.table_name == "RecommendationDismissal")
            .count()
    };
    assert_eq!(written(platform.audit.creates()), 2);

    let three = of.ids(&["Check Failing", "Table Late", "Pipeline Late"]);
    assert_eq!(
        change(&platform, &ada, "dismiss", &three).await?,
        ["Unchanged", "Unchanged", "Changed"]
    );
    assert_eq!(
        change(&platform, &ada, "restore", &three).await?,
        ["Changed", "Changed", "Changed"]
    );
    assert_eq!(told(&platform, &viewer).await?, of.all());
    assert_eq!(
        change(&platform, &ada, "restore", &two).await?,
        ["Unchanged", "Unchanged"]
    );
    assert_eq!(written(platform.audit.creates()), 3);
    assert_eq!(written(platform.audit.deletes()), 3);
    Ok(())
}

#[tokio::test]
async fn a_dismissal_lasts_while_the_same_problem_goes_on() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = Issues::new(&platform).await?;
    let ada = platform.member("DataObservabilityMember").await?;
    let every = change(&platform, &ada, "dismiss", &of.all()).await?;
    assert_eq!(every, vec!["Changed"; 10]);
    platform
        .run(&[
            r#"UPDATE "RecommendationDismissal" SET "createdAt" = now() - interval '5 days'
               WHERE "projectId" = '{project}'"#,
        ])
        .await?;
    let none = Vec::<String>::new();
    for (kind, goes_on, _) in KINDS {
        let goes_on = goes_on.replace("{record}", &of.record(kind).to_string());
        platform.run(&[&goes_on]).await?;
        assert_eq!(told(&platform, &ada).await?, none, "{kind}");
    }

    // Put right, and wrong again: a new problem, which nobody has looked at.
    let mut again = Vec::new();
    for (kind, _, begins_again) in KINDS {
        let begins_again = begins_again.replace("{record}", &of.record(kind).to_string());
        platform.run(&[&begins_again]).await?;
        again.push(of.id(kind));
        assert_eq!(told(&platform, &ada).await?, again, "{kind}");
    }
    let view = json!({ "isDismissed": true });
    assert_eq!(
        platform.ask(&ada, "/issues", view).await?["totalCount"],
        json!(0)
    );

    // Dismissing it once more takes the place of the dismissal that is over.
    let every = change(&platform, &ada, "dismiss", &of.all()).await?;
    assert_eq!(every, vec!["Changed"; 10]);
    assert_eq!(told(&platform, &ada).await?, none);
    let kept = platform
        .read(r#"SELECT 1 FROM "RecommendationDismissal" WHERE "projectId" = '{project}'"#)
        .await?;
    assert_eq!(kept.len(), 10);
    Ok(())
}

/// A check that failed and cannot run now, or a reconciliation, is another problem.
#[tokio::test]
async fn a_check_that_fails_another_way_is_told_of_again() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = Issues::new(&platform).await?;
    let ada = platform.member("ProjectOwner").await?;
    let ids = of.ids(&["Reconciliation Drifted"]);
    change(&platform, &ada, "dismiss", &ids).await?;
    platform
        .run(&[
            r#"UPDATE "DataReconciliation" SET "status" = 'Failed', "statusChangedAt" = now()
                 WHERE "name" = 'Orders'"#,
        ])
        .await?;
    let told = told(&platform, &ada).await?;
    let now = format!(
        "Reconciliation Could Not Run:{}",
        of.record("Reconciliation Drifted")
    );
    assert!(told.contains(&now), "{told:?}");
    Ok(())
}

#[tokio::test]
async fn only_who_acts_in_data_observability_dismisses_and_only_what_they_see() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = Issues::new(&platform).await?;
    let viewer = platform.member("DataObservabilityViewer").await?;
    let owner = platform.member("ProjectOwner").await?;
    let ids = json!({ "issueIds": of.ids(&["Table Late"]) });
    for path in ["/issues/dismiss", "/issues/restore"] {
        assert_eq!(
            platform.post(&viewer, path, ids.clone()).await?,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                refused("You do not have permission to do this in Data Observability.")
            )
        );
        assert_eq!(
            platform
                .post(&owner, path, json!({ "issueIds": ["orders"] }))
                .await?,
            (
                StatusCode::BAD_REQUEST,
                refused("Name the issues: issueIds.")
            )
        );
    }

    // What is no issue is not dismissed: that would hide the next one.
    let unknown = format!("Table Late:{}", Uuid::new_v4());
    let fine = format!("Pipeline Failed:{}", of.record("Pipeline Late"));
    assert_eq!(
        change(&platform, &owner, "dismiss", &[unknown, fine]).await?,
        ["Over", "Over"]
    );

    // Who reads everything and acts on some databases, by their label, dismisses what they act on:
    // those databases and their tables. A pipeline has no labels, so whoever acts in Data
    // Observability acts on it.
    let [label, crm, customers] = [(); 3].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                    VALUES ('{label}', 1, '{{project}}', 'Sales', 'sales', '#111111')"##
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "connectionString", "tableHealthStatus", "tableHealthCollectedAt")
                   SELECT '{crm}', 1, "projectId", 'CRM', 'manual:2', "kind", "connectionString",
                          "tableHealthStatus", "tableHealthCollectedAt"
                   FROM "DataStore" WHERE "_id" = '{}'"#,
                of.record("Collection Failed")
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{crm}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName",
                                            "assetKey", "name", "lastChangedAt", "updateIntervalInSeconds",
                                            "lateAt", "isDropped")
                   SELECT '{customers}', 1, "projectId", '{crm}', 'CRM', 'public.customers', 'customers',
                          "lastChangedAt", "updateIntervalInSeconds", "lateAt", false
                   FROM "DataAsset" WHERE "_id" = '{}'"#,
                of.record("Table Late")
            ),
        ])
        .await?;
    let labels = [label.to_string()];
    let (sales, _) = platform
        .member_with(&[
            ("DataObservabilityViewer", &[]),
            ("DataObservabilityMember", &labels),
        ])
        .await?;
    let mut asked = vec![
        format!("Collection Failed:{crm}"),
        format!("Table Late:{customers}"),
    ];
    asked.extend(of.ids(&[
        "Pipeline Late",
        "Collection Failed",
        "Table Late",
        "Check Failing",
    ]));
    let (changed, not) = ("Changed", "Not Permitted");
    assert_eq!(
        change(&platform, &sales, "dismiss", &asked).await?,
        [changed, changed, changed, not, not, not]
    );
    // And who reads only that database is told nothing of the others.
    let (limited, _) = platform
        .member_with(&[("DataObservabilityMember", &labels)])
        .await?;
    let (so_already, over) = ("Unchanged", "Over");
    assert_eq!(
        change(&platform, &limited, "dismiss", &asked).await?,
        [so_already, so_already, so_already, over, over, over]
    );
    assert_eq!(
        change(&platform, &limited, "restore", &asked[..3]).await?,
        [changed; 3]
    );
    // Everywhere alike they are told of that database, of every pipeline, and of what spans
    // databases.
    let [failed, stopped, drifted, product, late, could_not_run] = [
        "Pipeline Failed",
        "Pipeline Stopped",
        "Reconciliation Drifted",
        "Data Product Late",
        "Pipeline Late",
        "Reconciliation Could Not Run",
    ]
    .map(|kind| of.id(kind));
    let [crm, customers] = [&asked[0], &asked[1]].map(String::clone);
    assert_eq!(
        told(&platform, &limited).await?,
        [
            crm,
            failed,
            stopped,
            drifted,
            product,
            customers,
            late,
            could_not_run
        ]
    );
    let page = platform.ask(&owner, "/issues", json!({})).await?;
    assert_eq!(page["dismissedCount"], 0);
    Ok(())
}
