//! What becomes of the incidents and the status of a device while its polls cannot read what
//! these are about.

use super::*;
use crate::complete_monitoring::current_status;

/// The criteria of the only step of a monitor.
const CRITERIA: &str = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/\
                        monitorCriteriaInstanceArray";

impl Network {
    /// A monitor of `device` that opens an incident once any of `filters` is met.
    async fn watched_for_any(&self, device: Uuid, filters: Value) -> Result<Uuid, TestError> {
        let config = json!({ "networkDeviceId": device, "oids": [] });
        let config = Some(("networkDeviceMonitor", config));
        let mut steps = single_criteria_steps("step", "any", &self.seeded, filters, config);
        let criteria = steps.pointer_mut(CRITERIA).ok_or("no criteria")?;
        criteria[0]["value"]["filterCondition"] = json!("Any");
        self.monitor(steps).await
    }

    /// A monitor of `device` that is Degraded while a port is down and Offline while the device is,
    /// asked in this order.
    async fn watched_for_ports_first(
        &self,
        device: Uuid,
        degraded: Uuid,
    ) -> Result<Uuid, TestError> {
        let steps_for = |id: &str, filter: Value| {
            let config = json!({ "networkDeviceId": device, "oids": [] });
            let config = Some(("networkDeviceMonitor", config));
            single_criteria_steps("step", id, &self.seeded, json!([filter]), config)
        };
        let mut steps = steps_for("port", port_is_down("*"));
        let mut offline = steps_for("offline", is_down());
        let offline = offline.pointer_mut(CRITERIA).and_then(|all| all.get_mut(0));
        let offline = offline.ok_or("no criteria")?.take();
        let criteria = steps.pointer_mut(CRITERIA).and_then(Value::as_array_mut);
        let criteria = criteria.ok_or("no criteria")?;
        criteria[0]["value"]["monitorStatusId"] = json!(degraded);
        criteria.push(offline);
        self.monitor(steps).await
    }

    /// The name of the status that `monitor` has: the checks write that to the store.
    async fn status_of(&self, monitor: Uuid) -> Result<String, TestError> {
        let status = current_status(&self.store, monitor).await?;
        let name = sqlx::query_scalar(r#"SELECT "name" FROM "MonitorStatus" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&status)?)
            .fetch_one(&self.pool)
            .await?;
        Ok(name)
    }
}

/// Issue #17813: what a poll could not read is not taken for "nothing is wrong there". The
/// incidents of ports, rows and values stay open until a poll reads them again, and nobody is
/// paged for them a second time.
#[tokio::test]
async fn an_incident_stays_open_while_a_poll_cannot_read_what_it_is_about() -> TestResult {
    const LOAD: &str = "1.3.6.1.4.1.9.9.109.1.1.1.1.5.1";
    const PING_ANSWERS: &str = "SNMP does not answer, ping does";
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    network.has_tables(device, &json!([vpn_tunnels()])).await?;
    let unhealthy = |row: &str| {
        json!({
            "checkOn": "SNMP Table Row Is Unhealthy", "filterType": "True",
            "snmpMonitorOptions": { "tableKey": "vpn", "tableRow": row },
        })
    };
    let load = json!({
        "checkOn": "SNMP OID Value", "filterType": "Greater Than", "value": 80,
        "snmpMonitorOptions": { "oid": LOAD },
    });
    let mut monitors = Vec::new();
    for filter in [
        port_is_down("*"),
        port_is_down("Gi1/0/2"),
        unhealthy("*"),
        unhealthy("Berlin"),
        load,
    ] {
        monitors.push(network.watched_for(device, filter).await?);
    }

    let poll = |is_well: bool| {
        let mut report = walked(
            &network,
            tunnels_walked(if is_well { "up" } else { "down" }),
        );
        report["snmpResponse"]["interfaces"] = json!([
            port(1, "Gi1/0/1", true, json!({})),
            port(2, "Gi1/0/2", is_well, json!({})),
        ]);
        let load = if is_well { 10 } else { 95 };
        report["snmpResponse"]["oidResponses"] =
            json!([{ "oid": LOAD, "value": load, "type": "Gauge32" }]);
        report
    };
    let mut parts_not_read = poll(false);
    parts_not_read["snmpResponse"]["tableResults"] =
        json!([{ "key": "vpn", "rows": [], "failureCause": "Request timed out" }]);
    if let Some(snmp) = parts_not_read["snmpResponse"].as_object_mut() {
        snmp.remove("interfaces");
        snmp.insert(
            "interfaceWalkFailure".to_string(),
            json!("Request timed out"),
        );
    }
    let recorded = |poll: &str| {
        let mut report = network.node["polls"][poll].clone();
        report["probeCapabilities"] = json!(["snmpTables"]);
        report
    };
    let nobody_asks = |mut report: Value| {
        report["snmpResponse"]["oidResponses"] = json!([]);
        report["snmpResponse"]["tableResults"] = json!([]);
        if let Some(snmp) = report["snmpResponse"].as_object_mut() {
            snmp.remove("interfaces");
        }
        report
    };

    let start = Utc::now() - ChronoDuration::minutes(30);
    for (minute, about, report, open, times) in [
        (0, "something is wrong", poll(false), 5, 1),
        (3, "ports and tables were not read", parts_not_read, 5, 1),
        (6, "no answer to SNMP", recorded(PING_ANSWERS), 5, 1),
        (
            9,
            "no answer at all",
            recorded("neither SNMP nor ping answers"),
            5,
            1,
        ),
        (12, "it is as it was", poll(false), 5, 1),
        (15, "all is well", poll(true), 0, 1),
        (18, "something is wrong again", poll(false), 5, 2),
    ] {
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        assert_eq!(network.open_incidents().await?.len(), open, "{about}");
        for monitor in &monitors {
            let opened = network.opened(*monitor).await?;
            assert_eq!(opened.len(), times, "{about}: {opened:?}");
        }
    }

    // Nobody asks the device for its ports any more, nor for the table and the value. A Node probe
    // says then that it has nothing to read.
    network.has_tables(device, &json!([])).await?;
    for (minute, report) in [
        (21, nobody_asks(poll(false))),
        (27, recorded("no OIDs to read, ping answers")),
    ] {
        let again = start + ChronoDuration::minutes(minute - 1);
        network.reported(device, poll(false), again).await?;
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        let open = network.open_incidents().await?;
        assert!(open.is_empty(), "minute {minute}: {open:?}");
    }
    Ok(())
}

/// Issue #17813: a device that goes offline is said to be offline, also by a monitor whose first
/// criteria is about its ports. The incident of a port that was down before is there still when
/// the device is back, and is the same one.
#[tokio::test]
async fn a_device_that_goes_offline_is_offline_whatever_its_ports_were() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let degraded = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
             ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Degraded', $1::text, '#ffff00', 3)"#,
    )
    .bind(degraded)
    .bind(network.seeded.project_id)
    .execute(&network.pool)
    .await?;
    let monitor = network.watched_for_ports_first(device, degraded).await?;
    let ports = |is_up: bool| {
        let ports = [
            port(1, "Gi1/0/1", true, json!({})),
            port(2, "Gi1/0/2", is_up, json!({})),
        ];
        listing(&network, &ports)
    };
    let recorded = |poll: &str| network.node["polls"][poll].clone();
    let start = Utc::now() - ChronoDuration::minutes(30);
    for (minute, report, status, open, opened) in [
        (0, ports(false), "Degraded", 1, 1),
        (
            3,
            recorded("SNMP does not answer, ping does"),
            "Degraded",
            1,
            1,
        ),
        (
            5,
            recorded("neither SNMP nor ping answers"),
            "Offline",
            2,
            2,
        ),
        (10, ports(false), "Degraded", 1, 2),
        (15, ports(true), "Operational", 0, 2),
    ] {
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        assert_eq!(network.status_of(monitor).await?, status, "minute {minute}");
        assert_eq!(
            network.open_incidents().await?.len(),
            open,
            "minute {minute}"
        );
        assert_eq!(
            network.opened(monitor).await?.len(),
            opened,
            "minute {minute}"
        );
    }
    Ok(())
}

/// Issue #17821: "any port is down, or the device does not answer" is met by a device that lists no
/// port because it is off. That opens one incident of the device, beside those of its ports.
#[tokio::test]
async fn any_port_or_the_device_itself_is_met_by_a_device_that_is_off() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let filters = json!([port_is_down("*"), is_down()]);
    let monitor = network.watched_for_any(device, filters).await?;
    let ports = |is_up: bool| {
        let ports = [
            port(1, "Gi1/0/1", true, json!({})),
            port(2, "Gi1/0/2", is_up, json!({})),
        ];
        listing(&network, &ports)
    };
    let no_answer = network.node["polls"]["neither SNMP nor ping answers"].clone();
    let start = Utc::now() - ChronoDuration::minutes(30);
    for (minute, report, open, opened) in [
        (0, ports(false), 1, 1),
        (5, no_answer.clone(), 2, 2),
        (10, no_answer, 2, 2),
        (15, ports(false), 1, 2),
        (20, ports(true), 0, 2),
    ] {
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        assert_eq!(
            network.open_incidents().await?.len(),
            open,
            "minute {minute}"
        );
        assert_eq!(
            network.opened(monitor).await?.len(),
            opened,
            "minute {minute}"
        );
    }
    Ok(())
}

/// The owners of a monitor get a message when the earlier data that it compares with cannot be read
/// for an hour (#17765). What a poll did not bring is something else: the devices of a site that is
/// cut off have their incidents, and nobody gets a message for each of them besides.
#[tokio::test]
async fn nobody_gets_a_message_about_what_a_poll_did_not_bring() -> TestResult {
    let Some(mut network) = Network::open().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(100));
    network.evaluator = network.evaluator.with_cache(cache);
    let unusual = json!({
        "checkOn": "SNMP Interface Utilization (in %)", "filterType": "Anomalously High",
        "snmpMonitorOptions": { "interfaceName": "Gi1/0/2" },
    });
    let port_is_down = port_is_down("Gi1/0/2");
    let a_port_is_down = listing(&network, &[port(2, "Gi1/0/2", false, json!({}))]);
    let mut no_ports = a_port_is_down.clone();
    if let Some(snmp) = no_ports["snmpResponse"].as_object_mut() {
        snmp.remove("interfaces");
        let failure = json!("Request timed out");
        snmp.insert("interfaceWalkFailure".to_string(), failure);
    }
    let no_answer = network.node["polls"]["neither SNMP nor ping answers"].clone();
    let start = Utc::now() - ChronoDuration::hours(3);
    for (filters, not_read) in [
        (json!([port_is_down, unusual]), no_answer),
        (json!([port_is_down]), no_ports),
    ] {
        let device = network.device().await?;
        let monitor = network.watched_for_any(device, filters).await?;
        let down = a_port_is_down.clone();
        network.reported(device, down, start).await?;
        for minute in [5, 70, 140] {
            let at = start + ChronoDuration::minutes(minute);
            network.reported(device, not_read.clone(), at).await?;
        }
        assert_eq!(network.opened(monitor).await?.len(), 1);
    }
    // They are open still, so none of these polls could judge the port.
    assert_eq!(network.open_incidents().await?.len(), 2);
    let messages: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "payload"->>'jobName' LIKE 'Monitor:Say%'"#,
    )
    .fetch_one(&network.pool)
    .await?;
    assert_eq!(messages, 0);
    Ok(())
}
