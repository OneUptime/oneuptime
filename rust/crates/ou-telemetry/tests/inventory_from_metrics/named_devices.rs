//! The devices that a fleet's app names in `host.name` (#17982), through the ingest and on a live
//! PostgreSQL: each is a host in Inventory with its asset facts, and what the app sends stays with
//! its RUM application.

use crate::harness::{harness, says, text, TestResult};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::otlp_codec::TABLE_SPAN_V3;
use serde_json::json;
use std::collections::BTreeMap;

const DEVICE: &str = "store-0412-kiosk-02";

/// What the Android guide has a kiosk's app say, and what OpenTelemetry Android says of the device.
const KIOSK: [(&str, &str); 14] = [
    ("service.name", "kiosk-ordering"),
    ("telemetry.sdk.name", "opentelemetry"),
    ("telemetry.sdk.language", "java"),
    ("os.name", "Android"),
    ("os.type", "linux"),
    ("os.version", "11"),
    ("os.description", "Android Version 11 (API level 30)"),
    ("device.manufacturer", "Elo Touch Solutions"),
    ("device.model.name", "Elo-i3-15"),
    ("device.model.identifier", "Elo-i3-15"),
    ("host.name", DEVICE),
    ("host.serial_number", "SN-0412-02"),
    ("device.type", "kiosk"),
    ("device.location", "Store 0412"),
];

const HOSTS: &str = r#"SELECT "displayName", "identifyingAttributes", "descriptiveAttributes",
      "source", "resourceType", "lastSeenAt" IS NOT NULL AS "seen"
    FROM "InventoryItem"
    WHERE "projectId" = $1 AND "entityType" = 'host' AND "deletedAt" IS NULL"#;

#[tokio::test]
async fn a_device_that_an_app_names_is_a_host_in_inventory_alone() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.span(&KIOSK).await?;

    says(
        &h.row(HOSTS).await?,
        &json!({
            "displayName": DEVICE,
            "identifyingAttributes": {"host.name": DEVICE},
            "descriptiveAttributes": {
                "os.name": "Android",
                "os.type": "linux",
                "os.version": "11",
                "os.description": "Android Version 11 (API level 30)",
                "device.manufacturer": "Elo Touch Solutions",
                "device.model.name": "Elo-i3-15",
                "host.serial_number": "SN-0412-02",
                "device.type": "kiosk",
                "device.location": "Store 0412",
            },
            "source": "discovered", "resourceType": null, "seen": true,
        }),
    );

    // An app reports no metrics of a host, so there is nothing to show under Hosts.
    assert_eq!(h.count("Host").await?, 0);
    assert_eq!(h.count("Service").await?, 0);
    let application = h
        .row(r#"SELECT "_id", "name", "clientType" FROM "RumApplication" WHERE "projectId" = $1"#)
        .await?;
    says(
        &application,
        &json!({"name": "kiosk-ordering", "clientType": "mobile"}),
    );
    let spans = h.stored(TABLE_SPAN_V3).await?;
    assert_eq!(spans.len(), 1);
    let owner = text(&spans[0], "primaryEntityId");
    assert_eq!(owner, text(&application, "_id"));
    // The device's page finds what it sent by this key.
    let id = BTreeMap::from([("host.name".to_string(), DEVICE.to_string())]);
    let key = json!(entity_key(&h.project_id, EntityType::Host, &id));
    let keys = spans[0]["entityKeys"].as_array();
    assert!(keys.is_some_and(|keys| keys.contains(&key)), "{keys:?}");
    Ok(())
}

#[tokio::test]
async fn an_app_that_names_the_machine_it_runs_on_adds_none() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.span(&[
        ("service.name", "billing"),
        ("telemetry.sdk.name", "opentelemetry"),
        ("telemetry.sdk.language", "go"),
        ("host.name", "db-01"),
    ])
    .await?;
    assert!(h.rows(HOSTS).await?.is_empty());
    // The machine's own collector does.
    h.log(&[("host.name", "db-01"), ("os.type", "linux")], "started")
        .await?;
    says(&h.row(HOSTS).await?, &json!({"displayName": "db-01"}));
    assert_eq!(h.count("Host").await?, 1);
    Ok(())
}
