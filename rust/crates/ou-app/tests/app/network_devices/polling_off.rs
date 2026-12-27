//! A device whose polling is off: nobody asks how it is, so what its last poll found is no
//! statement about it any more, and none about its site.

use super::{Network, Shown};
use crate::support::{on_a_stack_of_its_own, TestResult};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

const ANSWERS: &str = "a device that is only pinged answers";
const DOES_NOT_ANSWER: &str = "a device that is only pinged does not answer";

/// What a device with a monitor shows, and its site. An outage opens an incident of the monitor,
/// and leaves it its status.
fn shows(is_reachable: Option<bool>, site: Option<&str>, alert: Option<&str>) -> Shown {
    let text = |text: &str| text.to_string();
    let of_its_monitor = Some(text("Operational"));
    (
        of_its_monitor,
        is_reachable,
        site.map(text),
        alert.map(text),
    )
}

fn is_down() -> Value {
    json!({ "checkOn": "Device Is Reachable (ICMP)", "filterType": "False" })
}

impl Network {
    async fn turns_polling(&self, device: Uuid, is_on: bool) -> TestResult {
        let polling = json!({ "isPollingEnabled": is_on });
        self.update("NetworkDevice", &[device], polling).await
    }

    /// When `device` was last polled, and when it last answered a poll.
    async fn last_times(
        &self,
        device: Uuid,
    ) -> TestResult<(Option<DateTime<Utc>>, Option<DateTime<Utc>>)> {
        let sql = r#"SELECT "lastPolledAt", "lastSeenAt" FROM "NetworkDevice" WHERE "_id" = $1"#;
        let times = sqlx::query_as(sql)
            .bind(device)
            .fetch_one(self.pool())
            .await?;
        Ok(times)
    }
}

/// Issue #20642: a device that nobody polls is neither up nor down, whichever way it came to
/// that. Its site is worked out without it, and it counts again from its next poll on.
#[test]
fn a_device_that_nobody_polls_has_no_say_in_its_site() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let severity = network.first("AlertSeverity", "TRUE").await?;
        let alerts = json!({ "shouldAlertWhenUnhealthy": true, "alertSeverityId": severity });
        let site = network.site("Berlin", alerts).await?;
        let at_site = json!({ "siteId": site });
        let router = network.device("10.80.0.1", at_site.clone()).await?;
        let switch = network.device("10.80.0.2", at_site).await?;
        let monitor = network.incident_monitor(switch, "Switch", is_down());
        let monitor = monitor.await?;
        let title = "Network site Berlin is Offline";
        let down = shows(Some(false), Some("Offline"), Some(title));
        let left_out = shows(None, Some("Operational"), None);

        network.poll(&[router, switch], ANSWERS).await?;
        network.poll(&[switch], DOES_NOT_ANSWER).await?;
        assert_eq!(network.shown(switch).await?, down);
        let last_times = network.last_times(switch).await?;

        network.turns_polling(switch, false).await?;
        assert_eq!(network.shown(switch).await?, left_out, "turned off");
        // Its probe was handed it before that, and reports it now.
        network.poll(&[switch], DOES_NOT_ANSWER).await?;
        assert_eq!(network.shown(switch).await?, left_out, "a late poll");
        assert_eq!(network.last_times(switch).await?, last_times);

        network.turns_polling(switch, true).await?;
        assert_eq!(network.shown(switch).await?, left_out, "turned on");
        network.poll(&[switch], DOES_NOT_ANSWER).await?;
        assert_eq!(network.shown(switch).await?, down, "polled again");
        assert_eq!(
            network.history(site).await?,
            ["Operational", "Offline", "Operational", "Offline"]
        );
        // The poll before the pause and the one after it found the same.
        assert_eq!(network.incidents_of(monitor).await?, ["Switch"]);

        // Turned off by a server that did not take its status from it yet.
        let sql = r#"UPDATE "NetworkDevice" SET "isPollingEnabled" = FALSE WHERE "_id" = $1"#;
        sqlx::query(sql)
            .bind(switch)
            .execute(network.pool())
            .await?;
        assert_eq!(network.shown(switch).await?, down);
        network.run("NetworkSite:RecomputeStaleRollups").await?;
        assert_eq!(network.shown(switch).await?, left_out, "swept");
        network.turns_polling(switch, true).await?;

        // Its probe is taken from it, and then from all.
        network.poll(&[switch], DOES_NOT_ANSWER).await?;
        assert_eq!(network.shown(switch).await?, down);
        let probe = network.probe["probeId"].clone();
        let without_probe = json!({ "probeId": null });
        network
            .update("NetworkDevice", &[switch], without_probe)
            .await?;
        assert_eq!(network.shown(switch).await?, left_out, "no probe");
        network
            .update("NetworkDevice", &[switch], json!({ "probeId": probe }))
            .await?;
        network.poll(&[switch], DOES_NOT_ANSWER).await?;
        assert_eq!(network.shown(switch).await?, down);
        let probe = Uuid::parse_str(probe.as_str().unwrap_or_default())?;
        network.delete("Probe", probe).await?;
        assert_eq!(network.shown(switch).await?, shows(None, None, None));
        // The other device has no monitor.
        assert_eq!(network.shown(router).await?, (None, None, None, None));
        Ok(())
    })
}

/// Issue #20642: the polls that did not come while a device's polling was off are none that
/// failed. A week later nobody is told that the device is silent, unless its polls do not come
/// once they are to.
#[test]
fn a_device_is_not_silent_for_the_time_its_polling_was_off() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let mut watched = Vec::new();
        for (address, name) in [("10.80.0.3", "Paused"), ("10.80.0.4", "Silent")] {
            let device = network.device(address, json!({})).await?;
            let monitor = network.incident_monitor(device, name, is_down()).await?;
            network.poll(&[device], ANSWERS).await?;
            watched.push((device, monitor));
        }
        let [(paused, of_paused), (_, of_silent)] = watched[..] else {
            return Err("two devices".into());
        };
        network.turns_polling(paused, false).await?;
        sqlx::query(
            r#"UPDATE "NetworkDevice" SET "lastPolledAt" = now() - interval '7 days',
                      "lastPollReceivedAt" = now() - interval '7 days'"#,
        )
        .execute(network.pool())
        .await?;
        network.turns_polling(paused, true).await?;
        network.run("NetworkDeviceMonitor:CheckStalePolls").await?;
        assert_eq!(network.incidents_of(of_silent).await?, ["Silent"]);
        assert!(network.incidents_of(of_paused).await?.is_empty());

        // A save of a device whose polling is on already changes nothing of that.
        let sql = r#"UPDATE "NetworkDevice" SET "lastPollReceivedAt" = now() - interval '16 minutes'
                     WHERE "_id" = $1"#;
        sqlx::query(sql)
            .bind(paused)
            .execute(network.pool())
            .await?;
        network.turns_polling(paused, true).await?;
        network.run("NetworkDeviceMonitor:CheckStalePolls").await?;
        assert_eq!(network.incidents_of(of_paused).await?, ["Paused"]);
        Ok(())
    })
}
