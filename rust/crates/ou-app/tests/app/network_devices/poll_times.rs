//! When a network device was polled: when the server took the poll in, however long that waited
//! for a worker, and never when a probe was handed the device.

use super::templates::Api;
use super::{Network, Shown};
use crate::support::{on_a_stack_of_its_own, TestResult};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

const REPORTED: &str = "/probe-ingest/probe/network-device/response/ingest";

impl Network {
    /// From now on every poll that comes in waits for a worker, until [`Self::is_taken`].
    async fn has_busy_workers(&self) -> TestResult {
        sqlx::raw_sql(
            r#"CREATE FUNCTION "wait"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 NEW."available_at" := now() + interval '1 day';
                 RETURN NEW;
               END $$;
               CREATE TRIGGER "wait" BEFORE INSERT ON "ou_jobs" FOR EACH ROW
               WHEN (NEW."queue" = 'probe-network-device-poll') EXECUTE FUNCTION "wait"();"#,
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The probe posted `report` at this time, and it waits for a worker: its job.
    async fn waits_since(&self, posted_at: DateTime<Utc>, report: Value) -> TestResult<i64> {
        self.post(REPORTED, report).await?;
        let job = sqlx::query_scalar(
            r#"UPDATE "ou_jobs"
               SET "payload" = jsonb_set("payload", '{dataReceivedAt}', to_jsonb($1::timestamptz))
               WHERE "id" = (SELECT max("id") FROM "ou_jobs"
                             WHERE "queue" = 'probe-network-device-poll')
               RETURNING "id""#,
        )
        .bind(posted_at)
        .fetch_one(self.pool())
        .await?;
        Ok(job)
    }

    /// A worker takes the poll that waits.
    async fn is_taken(&self, job: i64) -> TestResult {
        sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "id" = $1"#)
            .bind(job)
            .execute(self.pool())
            .await?;
        self.settled().await
    }

    /// What `device` answers when its port of 100 Mbit/s has taken in this many times 600 MB.
    fn port_has_taken_in(&self, device: Uuid, times: u64) -> Value {
        let mut report = self.polls["SNMP and ping answer"].clone();
        report["networkDeviceId"] = json!(device);
        report["snmpResponse"]["interfaces"] = json!([{
            "interfaceIndex": 1, "name": "uplink", "isAdministrativelyUp": true,
            "isOperationallyUp": true, "speedInBitsPerSecond": 100_000_000,
            "inOctets": 600_000_000 * times, "outOctets": 0,
        }]);
        report
    }

    /// How many polls of `device` are in its charts, which are written behind the check: asked
    /// again until there are `expected`.
    async fn charted(&self, device: Uuid, expected: usize) -> TestResult<usize> {
        let sql = format!(
            "SELECT value FROM MetricItemV3 WHERE primaryEntityId = '{device}' \
             AND name = 'oneuptime.monitor.online'"
        );
        let clickhouse = &self.composition.datastores.clickhouse;
        let deadline = Instant::now() + super::LIMIT;
        loop {
            let polls: Vec<Value> = clickhouse.query_json_rows(&sql).await?;
            if polls.len() == expected || Instant::now() >= deadline {
                return Ok(polls.len());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn is_reachable(&self, device: Uuid) -> TestResult<Option<bool>> {
        let is_reachable =
            sqlx::query_scalar(r#"SELECT "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#)
                .bind(device)
                .fetch_one(self.pool())
                .await?;
        Ok(is_reachable)
    }

    /// The ids of the devices that the probe is handed.
    async fn ids_handed_out(&self) -> TestResult<Vec<Value>> {
        let devices = self.handed_out().await?;
        let ids = devices
            .iter()
            .map(|device| device["networkDeviceId"].clone());
        Ok(ids.collect())
    }
}

/// Issue #17606: polls that waited are read as if a worker had taken each as soon as it came in,
/// in whichever order they are taken.
#[test]
fn a_poll_that_waited_is_timed_by_when_it_came_in() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let severity = network.first("AlertSeverity", "TRUE").await?;
        let alerts = json!({ "shouldAlertWhenUnhealthy": true, "alertSeverityId": severity });
        let site = network.site("Berlin", alerts).await?;
        let device = json!({
            "siteId": site, "snmpVersion": "V2c", "snmpCommunityString": "public",
        });
        let device = network.device("10.70.0.1", device).await?;
        let is_full = json!({ "checkOn": "SNMP Interface Utilization (in %)",
                              "filterType": "Greater Than", "value": 90 });
        let is_down = json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" });
        let full = network.incident_monitor(device, "Full", is_full).await?;
        let down = network.incident_monitor(device, "Down", is_down).await?;

        network.has_busy_workers().await?;
        let mut no_answer = network.polls["neither SNMP nor ping answers"].clone();
        no_answer["networkDeviceId"] = json!(device);
        let mut polls = Vec::new();
        let now = Utc::now();
        for (minutes_ago, report) in [
            (4, network.port_has_taken_in(device, 1)),
            (3, network.port_has_taken_in(device, 2)),
            (2, no_answer),
            (1, network.port_has_taken_in(device, 4)),
            (0, network.port_has_taken_in(device, 5)),
        ] {
            let posted_at = now - TimeDelta::minutes(minutes_ago);
            polls.push(network.waits_since(posted_at, report).await?);
        }
        let operational = || Some("Operational".to_string());
        let up: Shown = (operational(), Some(true), operational(), None);
        // The two in the middle are taken after the one that came in after them.
        for (poll, megabits) in [
            (0, None),
            (3, Some(80.0)),
            (1, Some(80.0)),
            (2, Some(80.0)),
            (4, Some(80.0)),
        ] {
            network.is_taken(polls[poll]).await?;
            let port: Option<f64> = sqlx::query_scalar(
                r#"SELECT "inRateMbps"::float8 FROM "NetworkInterface"
                   WHERE "networkDeviceId" = $1"#,
            )
            .bind(device)
            .fetch_one(network.pool())
            .await?;
            assert_eq!(port, megabits, "after poll {poll}");
            assert_eq!(network.shown(device).await?, up, "after poll {poll}");
        }
        for monitor in [full, down] {
            let opened = network.incidents_of(monitor).await?;
            assert_eq!(opened, Vec::<String>::new());
        }
        Ok(())
    })
}

/// Issue #17606: a poll that cannot be taken in holds up no other poll of its batch, and none is
/// taken in twice for it.
#[test]
fn a_poll_that_fails_leaves_the_others_of_its_batch_alone() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let mut devices = Vec::new();
        for address in ["10.71.0.1", "10.71.0.2", "10.71.0.3"] {
            devices.push(network.device(address, json!({})).await?);
        }
        let [first, second, third] = devices[..] else {
            return Err("three devices".into());
        };
        let refuse = format!(
            r#"CREATE FUNCTION "refuse"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'this device cannot be written now'; END $$;
               CREATE TRIGGER "refuse" BEFORE UPDATE ON "NetworkDevice" FOR EACH ROW
               WHEN (OLD."_id" = '{second}') EXECUTE FUNCTION "refuse"();"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(refuse))
            .execute(network.pool())
            .await?;
        let answers = "a device that is only pinged answers";
        network.poll(&devices, answers).await?;
        let taken_in = |second_is| [(first, Some(true), 1), second_is, (third, Some(true), 1)];
        for (device, is_reachable, polls) in taken_in((second, None, 0)) {
            assert_eq!(network.is_reachable(device).await?, is_reachable);
            assert_eq!(network.charted(device, polls).await?, polls);
        }

        // It is taken again later.
        sqlx::raw_sql(r#"DROP TRIGGER "refuse" ON "NetworkDevice""#)
            .execute(network.pool())
            .await?;
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "last_error" IS NOT NULL"#,
        )
        .execute(network.pool())
        .await?;
        network.settled().await?;
        for (device, is_reachable, polls) in taken_in((second, Some(true), 1)) {
            assert_eq!(network.is_reachable(device).await?, is_reachable);
            assert_eq!(network.charted(device, polls).await?, polls);
        }
        Ok(())
    })
}

/// Issue #17612: a device that a probe was handed is known no better than before, so it does not
/// count for its site until the probe reports it.
#[test]
fn a_new_device_counts_for_its_site_from_its_first_poll_on() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let severity = network.first("AlertSeverity", "TRUE").await?;
        let alerts = json!({ "shouldAlertWhenUnhealthy": true, "alertSeverityId": severity });
        let site = network.site("Hamburg", alerts).await?;
        let device = network
            .device("10.72.0.1", json!({ "siteId": site }))
            .await?;
        assert_eq!(network.ids_handed_out().await?, [json!(device)]);
        // The next one that is added has the site looked at again.
        network
            .device("10.72.0.2", json!({ "siteId": site }))
            .await?;
        assert_eq!(network.shown(device).await?, (None, None, None, None));

        let answers = "a device that is only pinged answers";
        network.poll(&[device], answers).await?;
        let up = (None, Some(true), Some("Operational".to_string()), None);
        assert_eq!(network.shown(device).await?, up);
        Ok(())
    })
}

/// Issue #17612: whoever presses Refresh on a device sees the new reading in the Inventory as soon
/// as the probe has polled it.
#[test]
fn a_device_that_is_refreshed_is_new_in_the_inventory_at_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let read = json!({ "snmpVersion": "V2c", "snmpCommunityString": "public" });
        let device = network.device("10.73.0.1", read).await?;
        let answers_with = |serial_number: &str| {
            let mut report = network.polls["SNMP and ping answer"].clone();
            report["networkDeviceId"] = json!(device);
            report["snmpResponse"]["entityInfo"] = json!({ "serialNumber": serial_number });
            report
        };
        let in_the_inventory = || async {
            let serial_number: Option<Option<String>> = sqlx::query_scalar(
                r#"SELECT "descriptiveAttributes"->>'host.serial_number' FROM "InventoryItem"
                   WHERE "resourceId" = $1"#,
            )
            .bind(device)
            .fetch_optional(network.pool())
            .await?;
            TestResult::Ok(serial_number.flatten())
        };
        assert_eq!(network.ids_handed_out().await?, [json!(device)]);
        network.post(REPORTED, answers_with("Q2SW-0001")).await?;
        // Where a run is, the job keeps in the Valkey that all tests share. So this run may go on
        // from where another test's is, past the network devices.
        let deadline = Instant::now() + super::LIMIT;
        while in_the_inventory().await?.is_none() && Instant::now() < deadline {
            network.run("TelemetryEntity:SyncInventoryEntities").await?;
        }
        assert_eq!(in_the_inventory().await?.as_deref(), Some("Q2SW-0001"));

        let refresh = format!("/network-device/{device}/refresh");
        let asked = api.post(&refresh, json!({})).await?;
        assert_eq!(asked["isProbeReading"], json!(true));
        assert_eq!(network.ids_handed_out().await?, [json!(device)]);
        network.post(REPORTED, answers_with("Q2SW-0002")).await?;
        assert_eq!(in_the_inventory().await?.as_deref(), Some("Q2SW-0002"));
        Ok(())
    })
}
