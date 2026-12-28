//! What telemetry makes rows of: every resource its attributes name, with what they say of
//! it, whichever one owns the batch.

use crate::harness::{harness, resource_metrics, says, text, TestResult};
use chrono::Utc;
use serde_json::json;

#[tokio::test]
async fn a_service_s_telemetry_keeps_what_it_runs_on() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.span(&[
        ("service.name", "checkout"),
        ("k8s.cluster.name", "prod"),
        ("k8s.namespace.name", "shop"),
        ("cloud.provider", "aws"),
        ("cloud.platform", "aws_eks"),
        // A trace says nothing of the collector that reads a Ceph cluster.
        ("ceph.cluster.name", "ceph"),
    ])
    .await?;
    assert_eq!(h.count("Service").await?, 1);
    assert_eq!(h.count("CephCluster").await?, 0);
    says(
        &h.row(
            r#"SELECT "name", "provider", "otelCollectorStatus" FROM "KubernetesCluster"
               WHERE "projectId" = $1"#,
        )
        .await?,
        // The platform as Node's `getKubernetesClusterProvider` labels `aws_eks`.
        &json!({"name": "prod", "provider": "EKS", "otelCollectorStatus": "connected"}),
    );
    Ok(())
}

#[tokio::test]
async fn a_host_says_what_it_is_when_it_is_first_seen_and_after() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let host = [
        ("host.name", "web-1"),
        ("host.id", "i-0abc"),
        ("host.arch", "amd64"),
        ("cloud.provider", "aws"),
        ("cloud.platform", "aws_ec2"),
        ("cloud.region", "eu-west-1"),
    ];
    // Named by what need not run on it, a host is none; its own metrics make it one.
    h.log(&host, "started").await?;
    assert_eq!(h.count("Host").await?, 0);
    h.metrics(vec![resource_metrics(
        &host,
        &[("system.cpu.utilization", 0.5, &[("state", "user")])],
        Utc::now(),
    )])
    .await?;
    let sql = r#"SELECT "name", "hostIdentifier", "hostId", "hostArch", "cloudPlatform",
          "cloudRegion", "osVersion", "otelCollectorStatus"
        FROM "Host" WHERE "projectId" = $1"#;
    says(
        &h.row(sql).await?,
        &json!({
            "name": "web-1", "hostIdentifier": "web-1", "hostId": "i-0abc", "hostArch": "amd64",
            "cloudPlatform": "aws_ec2", "cloudRegion": "eu-west-1", "osVersion": null,
            "otelCollectorStatus": "connected",
        }),
    );
    h.restart()?;
    h.log(
        &[
            host[0],
            ("os.type", "linux"),
            ("os.description", "Ubuntu 24.04"),
        ],
        "upgraded",
    )
    .await?;
    says(
        &h.row(sql).await?,
        &json!({"osVersion": "Ubuntu 24.04", "hostId": "i-0abc"}),
    );
    Ok(())
}

#[tokio::test]
async fn a_function_app_is_a_function_and_its_readings_name_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.scrape(
        &[
            ("service.name", "orders-func"),
            ("cloud.platform", "azure.functions"),
            ("cloud.provider", "azure"),
        ],
        &[("faas.invocations", 1.0, &[])],
    )
    .await?;
    says(
        &h.row(
            r#"SELECT "name", "functionIdentifier", "cloudPlatform", "cloudProvider"
               FROM "ServerlessFunction" WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({
            "name": "orders-func", "functionIdentifier": "orders-func",
            "cloudPlatform": "azure_functions", "cloudProvider": "azure",
        }),
    );
    // The function's pages filter by these two.
    let rows = h.stored("MetricItemV3").await?;
    let attributes = rows
        .first()
        .and_then(|row| row.get("attributes"))
        .ok_or("no row")?;
    says(
        attributes,
        &json!({
            "resource.faas.name": "orders-func",
            "resource.cloud.platform": "azure_functions",
        }),
    );
    Ok(())
}

#[tokio::test]
async fn a_fleet_s_readings_name_it_as_oneuptime_does() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let reading = [("iot_device_up", 1.0, &[("device.id", "s-1")][..])];
    h.scrape(&[("iot.fleet.name", "Warehouse")], &reading)
        .await?;
    h.restart()?;
    h.scrape(&[("iot.fleet.name", " warehouse ")], &reading)
        .await?;
    assert_eq!(h.count("IoTFleet").await?, 1);
    let rows = h.stored("MetricItemV3").await?;
    let attributes = rows
        .last()
        .and_then(|row| row.get("attributes"))
        .ok_or("no row")?;
    assert_eq!(text(attributes, "resource.iot.fleet.name"), "Warehouse");
    // Its pages find its readings by that name: it owns none.
    assert_eq!(
        rows.last().map(|row| text(row, "primaryEntityType")),
        Some("Unknown")
    );
    Ok(())
}

#[tokio::test]
async fn a_probe_s_check_says_nothing_of_the_collector() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let check = [
        ("openstack.cloud.name", "cloud-1"),
        ("openstack.check.source", "probe"),
    ];
    let cloud = r#"SELECT "lastSeenAt", "otelCollectorStatus" FROM "OpenStackCloud"
        WHERE "projectId" = $1"#;
    h.scrape(&check, &[("openstack_up", 1.0, &[])]).await?;
    sqlx::query(r#"UPDATE "OpenStackCloud" SET "otelCollectorStatus" = 'disconnected'"#)
        .execute(&h.pool)
        .await?;
    let before = h.row(cloud).await?;

    h.restart()?;
    h.scrape(&check, &[("openstack_up", 1.0, &[])]).await?;
    assert_eq!(h.row(cloud).await?, before);

    // Its collector's own readings do.
    h.restart()?;
    h.scrape(&check[..1], &[("openstack_up", 1.0, &[])]).await?;
    says(
        &h.row(cloud).await?,
        &json!({"otelCollectorStatus": "connected"}),
    );
    Ok(())
}
