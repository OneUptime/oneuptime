//! Issue #17744: a device is watched to the last of its ports, however many it has. What a
//! criteria asks of the device itself opens one incident for all of them (#17822).

use super::*;
use ou_monitor::monitor_metrics::names;

/// More ports than those of which a check writes down all that it measured.
const PORTS: u32 = 250;

/// A poll of a device whose last port is up or not, and uses this share of its speed.
fn poll_with_last_port(network: &Network, is_up: bool, used: u32) -> Value {
    let port = |n: u32| {
        let is_last = n == PORTS;
        let used = json!({ "utilizationPercent": if is_last { used } else { 20 } });
        port(n, &format!("Gi1/{n}"), is_up || !is_last, used)
    };
    let ports: Vec<Value> = (1..=PORTS).map(port).collect();
    listing(network, &ports)
}

impl Network {
    /// Judges `poll` by `monitor` as at `at`, which is also the time of what it writes down.
    async fn judged_at(&self, monitor: Uuid, poll: &Value, at: DateTime<Utc>) -> TestResult {
        let check = json!({
            "monitorId": monitor, "projectId": self.seeded.project_id, "probeId": self.probe,
            "monitorStepId": "step", "monitoredAt": at.to_rfc3339(), "isOnline": true,
            "pingResponse": poll["pingResponse"], "snmpResponse": poll["snmpResponse"],
        });
        self.evaluator.evaluate_network_device(&check, at).await?;
        Ok(())
    }

    /// Whether an incident of `monitor` is open.
    async fn is_open(&self, monitor: Uuid) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "Incident" i
                 JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" AND im."monitorId" = $1
                 JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                 WHERE NOT s."isResolvedState")"#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await
    }

    /// The metrics that the checks of `monitor` wrote down of a port.
    async fn metrics_of_port(&self, monitor: Uuid, port: &str) -> Result<Vec<String>, TestError> {
        let sql = format!(
            "SELECT DISTINCT name FROM MetricItemV3 WHERE primaryEntityId = '{monitor}' \
             AND attributes['interfaceName'] = '{port}' ORDER BY name"
        );
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        let names = rows.iter().filter_map(|row| row["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }
}

#[tokio::test]
async fn the_last_port_of_a_large_device_has_incidents_of_its_own() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let down = network.watched_for(device, port_is_down("*")).await?;
    let busy_for_ten_minutes = json!({
        "checkOn": "SNMP Interface Utilization (in %)", "filterType": "Greater Than", "value": 90,
        "snmpMonitorOptions": { "interfaceName": "*" },
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": {
            "timeValueInMinutes": 10, "evaluateOverTimeType": "Average",
        },
    });
    let busy = network.watched_for(device, busy_for_ten_minutes).await?;

    let start = Utc::now() - ChronoDuration::minutes(30);
    for (minute, is_up, used, open) in [
        (0, true, 20, [false, false]),
        // It was not busy ten minutes long: what the check before measured counts too.
        (5, false, 95, [true, false]),
        (11, false, 95, [true, true]),
        (14, true, 20, [false, false]),
    ] {
        let at = start + ChronoDuration::minutes(minute);
        let poll = poll_with_last_port(&network, is_up, used);
        for monitor in [down, busy] {
            network.judged_at(monitor, &poll, at).await?;
        }
        let found = [network.is_open(down).await?, network.is_open(busy).await?];
        assert_eq!(found, open, "minute {minute}");
    }
    for monitor in [down, busy] {
        let opened = network.opened(monitor).await?;
        let [(_, cause)] = opened.as_slice() else {
            return Err(format!("{opened:?}").into());
        };
        assert!(cause.contains(&format!("Gi1/{PORTS}")), "{cause}");
    }

    // Of the first ports a check writes down all that it measured, of the others what a criteria
    // looks back on.
    let used = names::SNMP_INTERFACE_UTILIZATION;
    let last = format!("Gi1/{PORTS}");
    assert_eq!(network.metrics_of_port(busy, &last).await?, [used]);
    assert!(network.metrics_of_port(down, &last).await?.is_empty());
    for monitor in [down, busy] {
        let of_first = network.metrics_of_port(monitor, "Gi1/1").await?;
        assert!(of_first.len() > 1, "{of_first:?}");
    }
    Ok(())
}

impl Network {
    /// A monitor of `device` that opens an incident once a port is down, or the device loses more
    /// than half of the packets, or once both are so.
    async fn watched_for_port_or_loss(
        &self,
        device: Uuid,
        condition: &str,
    ) -> Result<Uuid, TestError> {
        let config = json!({ "networkDeviceId": device, "oids": [] });
        let config = Some(("networkDeviceMonitor", config));
        let loses_packets = json!({
            "checkOn": "ICMP Packet Loss (in %)", "filterType": "Greater Than", "value": 50,
        });
        let filters = json!([port_is_down("*"), loses_packets]);
        let mut steps = single_criteria_steps("step", "met", &self.seeded, filters, config);
        let criteria = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/\
                        monitorCriteriaInstanceArray/0/value";
        let criteria = steps.pointer_mut(criteria).ok_or("no criteria")?;
        criteria["filterCondition"] = json!(condition);
        self.monitor(steps).await
    }

    /// Why the open incidents of `monitor` were opened, by what they are about: a port by its
    /// name, the device itself by none.
    async fn open_causes(&self, monitor: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT COALESCE(i."seriesLabels"->>'interfaceName', ''),
                      COALESCE(i."rootCause", '')
               FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" AND im."monitorId" = $1
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE NOT s."isResolvedState" ORDER BY 1"#,
        )
        .bind(monitor)
        .fetch_all(&self.pool)
        .await
    }
}

#[tokio::test]
async fn a_device_that_loses_packets_has_one_incident_however_many_ports_it_has() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let any = network.watched_for_port_or_loss(device, "Any").await?;
    let all = network.watched_for_port_or_loss(device, "All").await?;
    let last = format!("Gi1/{PORTS}");

    let start = Utc::now() - ChronoDuration::minutes(30);
    for (minute, is_up, loss, of_any, of_all) in [
        (0, true, 80, vec![""], vec![]),
        (3, false, 80, vec!["", &last], vec![last.as_str()]),
        (6, false, 0, vec![last.as_str()], vec![]),
        (9, true, 0, vec![], vec![]),
    ] {
        let mut poll = poll_with_last_port(&network, is_up, 20);
        poll["pingResponse"]["packetLossPercent"] = json!(loss);
        let at = start + ChronoDuration::minutes(minute);
        for (monitor, about) in [(any, of_any), (all, of_all)] {
            network.judged_at(monitor, &poll, at).await?;
            let open = network.open_causes(monitor).await?;
            let named: Vec<&str> = open.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(named, about, "minute {minute}: {open:?}");
            // With "Any" each says what is wrong with what it is about, with "All" everything.
            for (name, cause) in &open {
                let says = ["interface(s) down", "ICMP Packet Loss"].map(|of| cause.contains(of));
                let is_of_port = !name.is_empty();
                let expected = [is_of_port, monitor == all || !is_of_port];
                assert_eq!(says, expected, "minute {minute}: {cause}");
            }
        }
    }
    assert_eq!(network.opened(any).await?.len(), 2);
    assert_eq!(network.opened(all).await?.len(), 1);
    Ok(())
}
