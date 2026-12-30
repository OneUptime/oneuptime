//! The resources a cloud's own monitoring tells of, listed under Cloud.

use crate::harness::{harness, says, text, TestResult};
use serde_json::json;

const ROWS: &str = r#"SELECT "_id", "name", "resourceIdentifier", "cloudResourceKind", "cloudProvider",
      "cloudResourceType", "providerResourceId", "cloudRegion", "cloudAccountId",
      "cloudResourceGroup", "telemetryAttributes", "otelCollectorStatus", "isArchived"
    FROM "CloudResource" WHERE "projectId" = $1 ORDER BY "createdAt", "name""#;

#[tokio::test]
async fn cloudwatch_s_and_azure_monitor_s_resources_are_listed_once() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let stream = [
        ("cloud.provider", "aws"),
        ("cloud.account.id", "123456789012"),
        ("cloud.region", "us-east-1"),
    ];
    let cpu = "amazonaws.com/AWS/RDS/CPUUtilization";
    let database = |name: &'static str| {
        [
            ("Namespace", "AWS/RDS"),
            ("Dimensions.DBInstanceIdentifier", name),
        ]
    };
    h.scrape(
        &stream,
        &[
            (cpu, 12.0, &database("orders")),
            (
                "amazonaws.com/AWS/RDS/FreeStorageSpace",
                5.0,
                &database("orders"),
            ),
        ],
    )
    .await?;
    let rows = h.rows(ROWS).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    says(
        &rows[0],
        &json!({
            "name": "orders", "cloudResourceKind": "resource", "cloudProvider": "aws",
            "cloudResourceType": "AWS::RDS::DBInstance", "cloudRegion": "us-east-1",
            "providerResourceId": "arn:aws:rds:us-east-1:123456789012:db:orders",
            "cloudAccountId": "123456789012", "otelCollectorStatus": "connected",
            "telemetryAttributes": {
                "Namespace": "AWS/RDS", "Dimensions.DBInstanceIdentifier": "orders",
                "resource.cloud.account.id": "123456789012", "resource.cloud.region": "us-east-1",
            },
        }),
    );

    // Another of its name, in Azure: told apart by its type.
    let vm = "/subscriptions/sub-1/resourceGroups/Shop/providers/Microsoft.Compute/virtualMachines/orders";
    h.scrape(
        &[("cloud.provider", "azure")],
        &[(
            "azure_percentage_cpu_average",
            3.0,
            &[
                ("azuremonitor.resource_id", vm),
                ("name", "orders"),
                ("location", "westeurope"),
            ],
        )],
    )
    .await?;
    let rows = h.rows(ROWS).await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    says(
        &rows[1],
        &json!({
            "name": "orders (Virtual Machine)", "cloudResourceGroup": "Shop",
            "cloudAccountId": "sub-1", "providerResourceId": vm,
        }),
    );

    // Seen again by another process: the same rows, seen later.
    sqlx::query(r#"UPDATE "CloudResource" SET "lastSeenAt" = now() - interval '2 hours', "otelCollectorStatus" = 'disconnected'"#)
        .execute(&h.pool)
        .await?;
    h.restart()?;
    h.open_gates("cloud-monitored-resource-sighting", text(&rows[0], "_id"))
        .await;
    h.scrape(&stream, &[(cpu, 14.0, &database("orders"))])
        .await?;
    let rows = h.rows(ROWS).await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(text(&rows[0], "otelCollectorStatus"), "connected");
    assert_eq!(text(&rows[1], "otelCollectorStatus"), "disconnected");
    Ok(())
}
