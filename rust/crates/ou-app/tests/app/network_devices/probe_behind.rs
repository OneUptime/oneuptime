//! What the owner of a probe hears while network devices wait for it.

use super::Network;
use crate::support::{on_a_stack_of_its_own, TestResult};
use serde_json::json;

/// Issue #17641: a device whose probe is behind waits for its poll. Its monitor opens nothing
/// meanwhile, and the owner of the probe is told so once.
#[test]
fn the_owner_of_a_probe_is_told_once_that_devices_wait_for_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let device = network.device("10.50.0.1", json!({})).await?;
        let is_down = json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" });
        let monitor = network
            .incident_monitor(device, "It is down", is_down)
            .await?;
        sqlx::query(
            r#"UPDATE "NetworkDevice" SET "lastPolledAt" = now() - interval '20 minutes',
                   "nextPollAt" = now() - interval '9 minutes'
               WHERE "_id" = $1"#,
        )
        .bind(device)
        .execute(network.pool())
        .await?;
        sqlx::query(
            r#"UPDATE "Probe" SET "connectionStatus" = 'connected', "lastAlive" = now(),
                   "devicePollsLateSince" = now() - interval '12 minutes',
                   "devicePollsLastLateAt" = now(),
                   "devicePollsLastLateDueAt" = now() - interval '9 minutes'
               WHERE "projectId" = $1"#,
        )
        .bind(network.project)
        .execute(network.pool())
        .await?;
        for _ in 0..2 {
            network.run("NetworkDeviceMonitor:CheckStalePolls").await?;
        }
        let told: Vec<String> = sqlx::query_scalar(
            r#"SELECT "subject" FROM "EmailLog"
               WHERE "toEmail" = 'network@example.com' AND "subject" LIKE '[Probe %'"#,
        )
        .fetch_all(network.pool())
        .await?;
        assert_eq!(told, ["[Probe Behind] Office"]);
        assert!(network.incidents_of(monitor).await?.is_empty());
        Ok(())
    })
}
