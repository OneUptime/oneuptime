//! What an investigation is told of the changes made in a cloud account that a label sets apart
//! from a reader of its incident (#18873), over a real ClickHouse: only those to a resource that
//! OneUptime lists, which each of them may see.

use std::sync::Arc;

use chrono::{Duration, SubsecRound, Utc};
use ou_ai::{HttpClickHouseQueryClient, AI_INCIDENT_INVESTIGATION_FEATURE};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{first_request, insert, ndjson, section, with, Shop, TestResult};
use crate::investigation_engine::{Reply, ScriptedProjectLlm};

const IN_SHOP: &str = "Queue made in shop";
const IN_PAYROLL: &str = "Queue made in payroll";
const LISTED: &str = "web-1 was stopped in payroll";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_in_an_account_set_apart_is_not_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "ChangeEventV1",
        "SpanItemV3",
        "ExceptionItemV3",
        "LogItemV3",
    ];
    let (telemetry, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?);
    let server = telemetry.server();
    let reads = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        telemetry.database(),
    )?;
    let shop = Shop::open(pool.clone(), Some(Arc::new(reads))).await?;
    let account = |name: &str, number: &str| {
        json!({
            "projectId": shop.project, "name": name, "provider": "AWS", "accountId": number,
        })
    };
    let open = insert(&pool, "CloudAccount", account("Shop", "111122223333")).await?;
    let payroll = insert(&pool, "CloudAccount", account("Payroll", "444455556666")).await?;
    let label = ("labelId", shop.label);
    shop.link("CloudAccountLabel", ("cloudAccountId", payroll), label)
        .await?;

    let opened = (Utc::now() - Duration::minutes(20)).trunc_subsecs(0);
    let at = (opened - Duration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let change = |title: &str, account: Uuid, more: Value| {
        let attributes = json!({
            "cloud.provider": "aws", "oneuptime.change.source": "cloud",
            "oneuptime.cloud_account.id": account,
        });
        let attributes = with(attributes, more);
        let keys: Vec<&String> = attributes
            .as_object()
            .into_iter()
            .flat_map(|attributes| attributes.keys())
            .collect();
        json!({
            "_id": Uuid::new_v4(), "projectId": shop.project, "time": at, "createdAt": at,
            "retentionDate": "2099-01-01 00:00:00", "eventType": "Config Change",
            "title": title, "attributes": attributes, "attributeKeys": keys,
        })
    };
    let of_listed = json!({ "oneuptime.resource.id": Uuid::new_v4() });
    let changes = [
        change(IN_SHOP, open, json!({})),
        change(IN_PAYROLL, payroll, json!({})),
        change(LISTED, payroll, of_listed),
    ];
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&changes).as_bytes())
        .await?;

    // While the project keeps nobody from anything, every change is told.
    for (number, expected) in [
        (1, vec![IN_SHOP, IN_PAYROLL, LISTED]),
        (2, vec![IN_SHOP, LISTED]),
    ] {
        if number == 2 {
            let team = json!({ "projectId": shop.project, "name": "Finance", "slug": "finance" });
            let team = insert(&pool, "Team", team).await?;
            let reads = json!({
                "projectId": shop.project, "teamId": team, "permission": "ReadCloudResource",
                "scope": "All", "isBlockPermission": false,
            });
            let reads = insert(&pool, "TeamPermission", reads).await?;
            shop.link("TeamPermissionLabel", ("teamPermissionId", reads), label)
                .await?;
        }
        let incident = shop
            .incident(
                number,
                "Checkout is slow",
                false,
                json!({ "createdAt": opened }),
            )
            .await?;
        let llm = ScriptedProjectLlm::judging(&pool, vec![Reply::Report], "INCONCLUSIVE");
        shop.investigate("triggeredByIncidentId", incident, &llm)
            .await?;
        let (_, question) = first_request(&llm, AI_INCIDENT_INVESTIGATION_FEATURE)?;
        let changes = section(&question, "# Recent changes");
        let told: Vec<&str> = [IN_SHOP, IN_PAYROLL, LISTED]
            .into_iter()
            .filter(|title| changes.contains(title))
            .collect();
        assert_eq!(told, expected, "{question}");
    }
    Ok(())
}
