//! What telemetry says of a machine is on its item in Inventory with the first batch that carries
//! it, whether its logs say it or its metrics alone (#20378), and stays while it is said.

use crate::harness::{cache_between_windows, harness, Harness, TestResult};
use serde_json::{json, Value};

/// What the logs of a machine say of it.
const LOGS: [(&str, &str); 3] = [
    ("host.name", "web-01"),
    ("os.type", "linux"),
    ("os.description", "Ubuntu 24.04"),
];
/// What the guide of the host collector stamps onto its metrics too.
const ASSET: [(&str, &str); 4] = [
    ("host.serial_number", "SN-4711"),
    ("device.manufacturer", "Dell Inc."),
    ("device.model.name", "PowerEdge R650"),
    ("device.firmware.version", "1.9.2"),
];

impl Harness {
    async fn metrics_of(&self, resource: &[(&str, &str)]) -> TestResult {
        let load = ("system.cpu.load_average.1m", 0.4, &[][..]);
        self.scrape(resource, &[load]).await
    }

    /// What Inventory holds of the project's one host.
    async fn details(&self) -> Result<Value, Box<dyn std::error::Error>> {
        let host = self
            .row(
                r#"SELECT "descriptiveAttributes" FROM "InventoryItem"
                   WHERE "projectId" = $1 AND "entityType" = 'host' AND "deletedAt" IS NULL"#,
            )
            .await?;
        Ok(host["descriptiveAttributes"].clone())
    }
}

#[tokio::test]
async fn what_only_the_metrics_of_a_host_say_is_kept_with_their_first_batch() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    h.log(&LOGS, "started").await?;
    let mut details = json!({"os.type": "linux", "os.description": "Ubuntu 24.04"});
    assert_eq!(h.details().await?, details);

    let metrics = [&LOGS[..], &ASSET].concat();
    h.metrics_of(&metrics).await?;
    for (key, value) in ASSET {
        details[key] = json!(value);
    }
    assert_eq!(h.details().await?, details);

    // What says nothing new is not written again in the same five minutes, whichever kind it is.
    let last_seen = r#"SELECT "lastSeenAt" < NOW() - INTERVAL '1 hour' AS "isOld"
        FROM "InventoryItem" WHERE "projectId" = $1 AND "entityType" = 'host'"#;
    sqlx::query(r#"UPDATE "InventoryItem" SET "lastSeenAt" = NOW() - INTERVAL '3 hours'"#)
        .execute(&h.pool)
        .await?;
    for _ in 0..2 {
        h.log(&LOGS, "still there").await?;
        h.metrics_of(&metrics).await?;
        h.metrics_of(&LOGS).await?;
    }
    assert_eq!(h.row(last_seen).await?["isOld"], true);
    h.restart()?;
    h.log(&LOGS, "still there").await?;
    assert_eq!(h.row(last_seen).await?["isOld"], false);
    assert_eq!(h.details().await?, details);
    Ok(())
}

#[tokio::test]
async fn two_kinds_of_telemetry_that_say_different_things_do_not_take_turns() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let cache = cache_between_windows();
    h.next_window(&cache)?;
    let metrics = |description, firmware| {
        [
            ("host.name", "web-01"),
            ("os.description", description),
            ("device.firmware.version", firmware),
        ]
    };
    let held = |description: &str, firmware: &str| {
        json!({
            "os.type": "linux",
            "os.description": description,
            "device.firmware.version": firmware,
        })
    };
    h.log(&LOGS, "started").await?;
    for _ in 0..3 {
        h.metrics_of(&metrics("Ubuntu 24.04.3 LTS", "1.9.2"))
            .await?;
        assert_eq!(h.details().await?, held("Ubuntu 24.04", "1.9.2"));
        h.log(&LOGS, "still there").await?;
        assert_eq!(h.details().await?, held("Ubuntu 24.04", "1.9.2"));
        h.next_window(&cache)?;
    }

    // Each kind changes what it said itself.
    h.metrics_of(&metrics("Ubuntu 24.04.3 LTS", "2.0.0"))
        .await?;
    assert_eq!(h.details().await?, held("Ubuntu 24.04", "2.0.0"));
    let logs = [LOGS[0], LOGS[1], ("os.description", "Ubuntu 26.04")];
    h.log(&logs, "upgraded").await?;
    assert_eq!(h.details().await?, held("Ubuntu 26.04", "2.0.0"));
    Ok(())
}
