//! The alerts CrowdSec sends through its connection (`PushedConnectionAlerts.test.ts`): the
//! connection a request names, and what its alerts leave in the project's security events, its
//! cases and the connection's row.

use crate::support::{add_project, server, text, Server, TestResult};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_domain_platform::security_connections::pushed::{
    forget_pushed_connections, PushedConnection, NOT_A_CONNECTION_ID, NO_CONNECTION_RECEIVES_ALERTS,
};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_security::connector_normalizers::crowdsec::normalize;
use ou_security::connector_normalizers::neuvector;
use ou_security::log_parsers::json::{parse, JsValue};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::Provider;
use serde_json::{json, Value};
use uuid::Uuid;

const CASES: &str = r#"SELECT to_jsonb(c) FROM "SecurityCase" c ORDER BY "createdAt""#;

fn at(minutes_ago: i64) -> String {
    (Utc::now() - Duration::minutes(minutes_ago)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// An alert as CrowdSec's notification plugin sends it.
pub(super) fn alert(scenario: &str, address: &str, uuid: &str, extra: Value) -> Value {
    let mut alert = json!({
        "capacity": 5,
        "decisions": [{
            "duration": "4h", "origin": "crowdsec", "scenario": scenario,
            "scope": "Ip", "type": "ban", "value": address,
        }],
        "events": [],
        "events_count": 6,
        "leakspeed": "10s",
        "message": format!("Ip {address} performed '{scenario}'"),
        "scenario": scenario,
        "scenario_hash": "4441dcff07020f6690d998b7101e642359ba405c2abb83565bbbdcee36de280f",
        "scenario_version": "0.1",
        "simulated": false,
        "source": { "ip": address, "scope": "Ip", "value": address },
        "start_at": at(10),
        "stop_at": at(10),
        "uuid": uuid,
    });
    if let (Some(alert), Some(extra)) = (alert.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            alert.insert(key.clone(), value.clone());
        }
    }
    alert
}

/// What CrowdSec sends: a brute force and an AppSec exploit, its test notification and a person's
/// ban - two of CrowdSec's detections, and two that are none.
pub(super) fn alerts() -> Vec<Value> {
    vec![
        alert(
            "crowdsecurity/ssh-bf",
            "35.188.49.176",
            "0b8f1c33-5a4e-4d6f-9e2a-7c1d3b5a9f01",
            json!({ "events": [{ "meta": [
                { "key": "target_user", "value": "root" },
                { "key": "machine", "value": "bastion-01" },
            ], "timestamp": at(10) }] }),
        ),
        alert(
            "crowdsecurity/crowdsec-appsec-outofband",
            "203.0.113.7",
            "a0ad365a-ef08-4c18-af80-20cc02625c35",
            json!({ "meta": [{ "key": "target_host", "value": "[\"shop.example.com\"]" }] }),
        ),
        alert(
            "test alert",
            "10.10.10.10",
            "5d1f7c2a-9b3e-4f60-8d21-3c4b5a6e7f80",
            json!({}),
        ),
        alert(
            "manual 'ban' from 'localhost'",
            "198.51.100.23",
            "6b0e2f53-3c43-4a0c-9a66-6f2f1d0d8f4e",
            json!({ "kind": "cscli", "decisions": [{
                "duration": "24h", "origin": "cscli", "scenario": "manual 'ban' from 'localhost'",
                "scope": "Ip", "type": "ban", "value": "198.51.100.23",
            }] }),
        ),
    ]
}

/// The alerts as the ingest hands them over: read as CrowdSec's.
pub(super) fn normalized(alerts: &[Value]) -> Vec<NormalizedEvent> {
    alerts
        .iter()
        .filter_map(|alert| match parse(&alert.to_string()) {
            Some(JsValue::Object(alert)) => Some(normalize(&alert)),
            _ => None,
        })
        .collect()
}

pub(super) async fn connect_crowdsec(server: &Server) -> TestResult<Uuid> {
    let connection = server
        .connect(
            "crowdsec",
            json!({ "lapiUrl": "https://lapi.example.com:8080" }),
            json!({}),
        )
        .await?;
    // A brute force opens a case too.
    server
        .change(connection, r#""caseMinimumSeverity" = 'Medium'"#)
        .await?;
    Ok(connection)
}

pub(super) fn connections(server: &Server) -> SecurityConnections {
    SecurityConnections::new(server.deps.clone())
}

fn moment(row: &Value, key: &str) -> TestResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text(row, key))?.with_timezone(&Utc))
}

// ---------- the connection a request names ----------

#[tokio::test]
async fn is_the_projects_connection_of_a_product_that_sends_its_alerts() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let found = connections(&server)
        .find_pushed_connection(server.project, &connection.to_string())
        .await?;
    assert_eq!(
        found,
        Ok(PushedConnection {
            id: connection,
            provider: Provider::CrowdSec,
        })
    );
    // As the address is copied, around it what a sender may add.
    let padded = format!(" {} ", connection.to_string().to_uppercase());
    assert!(connections(&server)
        .find_pushed_connection(server.project, &padded)
        .await?
        .is_ok());
    Ok(())
}

#[tokio::test]
async fn is_refused_with_where_to_copy_it_from_when_it_is_no_id_no_connection_or_a_polled_products(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let runs = connections(&server);
    assert_eq!(
        runs.find_pushed_connection(server.project, "not-an-id")
            .await?,
        Err(NOT_A_CONNECTION_ID)
    );
    assert_eq!(
        runs.find_pushed_connection(server.project, &Uuid::new_v4().to_string())
            .await?,
        Err(NO_CONNECTION_RECEIVES_ALERTS)
    );
    let okta = server.connect_okta().await?;
    assert_eq!(
        runs.find_pushed_connection(server.project, &okta.to_string())
            .await?,
        Err(NO_CONNECTION_RECEIVES_ALERTS)
    );
    assert!(NO_CONNECTION_RECEIVES_ALERTS
        .contains("Copy the address from the connection's Send alerts"));
    Ok(())
}

#[tokio::test]
async fn of_another_project_is_none_of_this_ones() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let other = add_project(&server.pool).await?;
    assert_eq!(
        connections(&server)
            .find_pushed_connection(other, &connection.to_string())
            .await?,
        Err(NO_CONNECTION_RECEIVES_ALERTS)
    );
    Ok(())
}

#[tokio::test]
async fn is_read_once_a_minute_however_many_requests_name_it() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let runs = connections(&server);
    let id = connection.to_string();
    assert!(runs
        .find_pushed_connection(server.project, &id)
        .await?
        .is_ok());
    // Gone, and still the one read a moment ago until its minute is up.
    sqlx::query(r#"DELETE FROM "SecurityEventConnection" WHERE "_id" = $1"#)
        .bind(connection)
        .execute(&server.pool)
        .await?;
    for _ in 0..5 {
        assert!(runs
            .find_pushed_connection(server.project, &id)
            .await?
            .is_ok());
    }
    forget_pushed_connections();
    assert_eq!(
        runs.find_pushed_connection(server.project, &id).await?,
        Err(NO_CONNECTION_RECEIVES_ALERTS)
    );
    Ok(())
}

// ---------- alerts sent through it ----------

#[tokio::test]
async fn are_stored_once_as_the_connections_screened_and_its_detections_only_open_cases(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    // A rule of the project's that runs in real time, about every address.
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
               "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CrowdSec', $3, true, true, 5, 'principalIp', 1,
                     true, false, true, true, 'System', NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(server.project)
    .bind("title: CrowdSec\ndetection:\n  s: {vendorName: CrowdSec}\n  condition: s")
    .execute(&server.pool)
    .await?;

    let result = connections(&server)
        .receive_pushed_alerts(server.project, connection, normalized(&alerts()))
        .await?;
    assert_eq!(
        (
            result.received,
            result.duplicates,
            result.detections,
            result.rows.len()
        ),
        (4, 0, 2, 4)
    );

    let events = server.events().await?;
    assert_eq!(events.len(), 4);
    for event in &events {
        let attributes = &event["attributes"];
        assert_eq!(
            attributes["oneuptime.security_connection.id"],
            json!(connection.to_string())
        );
        assert_eq!(
            attributes["oneuptime.security_connection.provider"],
            json!("crowdsec")
        );
        assert_eq!(
            (text(event, "vendorName"), text(event, "productName")),
            ("CrowdSec", "CrowdSec")
        );
    }

    // Screened: queued for the rule that runs in real time.
    let queued = server
        .rows(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
        )
        .await?;
    assert!(!queued.is_empty());

    // The brute force and the AppSec alert open cases; not the test, not the person's ban.
    let cases = server.rows(CASES).await?;
    assert_eq!(cases.len(), 2, "{cases:?}");
    let titles: Vec<&str> = cases.iter().map(|case| text(case, "title")).collect();
    assert!(
        titles.iter().any(|title| title.contains("SSH Bruteforce")),
        "{titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|title| title.contains("Triggered multiple OutOfBand CrowdSec AppSec rules")),
        "{titles:?}"
    );
    Ok(())
}

#[tokio::test]
async fn notes_when_the_last_of_them_arrived() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let before = Utc::now() - Duration::seconds(5);
    connections(&server)
        .receive_pushed_alerts(server.project, connection, normalized(&alerts()))
        .await?;
    let row = server.connection(connection).await?;
    assert!(moment(&row, "lastEventIngestedAt")? >= before);
    Ok(())
}

#[tokio::test]
async fn an_alert_sent_again_or_twice_in_one_batch_is_stored_once_and_opens_nothing_new(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let runs = connections(&server);
    let sent = alerts();
    runs.receive_pushed_alerts(server.project, connection, normalized(&sent[..1]))
        .await?;
    assert_eq!(server.rows(CASES).await?.len(), 1);

    let mut again = normalized(&sent);
    again.extend(normalized(&sent));
    let result = runs
        .receive_pushed_alerts(server.project, connection, again)
        .await?;
    assert_eq!(
        (
            result.received,
            result.rows.len(),
            result.duplicates,
            result.detections
        ),
        (8, 3, 5, 1)
    );
    assert_eq!(server.events().await?.len(), 4);
    // Only the AppSec alert's case is new.
    assert_eq!(server.rows(CASES).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_batch_of_nothing_new_stores_nothing_and_notes_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let runs = connections(&server);
    runs.receive_pushed_alerts(server.project, connection, normalized(&alerts()))
        .await?;
    server
        .change(connection, r#""lastEventIngestedAt" = NULL"#)
        .await?;
    let result = runs
        .receive_pushed_alerts(server.project, connection, normalized(&alerts()))
        .await?;
    assert_eq!((result.rows.len(), result.duplicates), (0, 4));
    assert_eq!(server.events().await?.len(), 4);
    assert_eq!(server.rows(CASES).await?.len(), 2);
    assert_eq!(
        server.connection(connection).await?["lastEventIngestedAt"],
        Value::Null
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_that_is_not_enabled_keeps_them_as_events_and_opens_no_case() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    server.change(connection, r#""isEnabled" = false"#).await?;
    let result = connections(&server)
        .receive_pushed_alerts(server.project, connection, normalized(&alerts()))
        .await?;
    assert_eq!(result.rows.len(), 4);
    assert_eq!(server.events().await?.len(), 4);
    assert!(server.rows(CASES).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn alerts_naming_another_projects_connection_are_none_of_its() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let other = add_project(&server.pool).await?;
    let result = connections(&server)
        .receive_pushed_alerts(other, connection, normalized(&alerts()))
        .await?;
    assert_eq!((result.received, result.rows.len()), (4, 0));
    assert!(server.events().await?.is_empty());
    Ok(())
}

/// NeuVector's events as the ingest hands them over: read as NeuVector's.
fn neuvector_events(payloads: &[Value]) -> Vec<NormalizedEvent> {
    payloads
        .iter()
        .filter_map(|payload| match parse(&payload.to_string()) {
            Some(JsValue::Object(payload)) => neuvector::normalize(&payload),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn neuvectors_runtime_detections_open_cases_and_its_cve_reports_add_to_the_risk_of_their_node(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect("neuvector", json!({}), json!({})).await?;
    server
        .change(connection, r#""caseMinimumSeverity" = 'Medium'"#)
        .await?;
    let reported = at(10);
    let events = neuvector_events(&[
        // A runtime detection on worker-01's checkout workload.
        json!({
            "cluster": "prod-1", "name": "Container.Suspicious.Process", "level": "Critical",
            "reported_at": reported, "host_name": "worker-01", "workload_name": "checkout-1",
            "workload_domain": "payments", "proc_name": "nc", "id": "nv-incident-1",
        }),
        // A CVE scan report of worker-02's payments workload: no case, but risk.
        json!({
            "cluster_name": "prod-1", "name": "Container.Scan.Report", "level": "Info",
            "reported_at": reported, "host_name": "worker-02", "workload_id": "abc",
            "workload_name": "payments-api", "workload_domain": "payments",
            "critical_vul_cnt": 1, "high_vul_cnt": 0, "critical_vuls": ["CVE-2024-1111"],
        }),
        // NeuVector's own quarantine of the workload: neither.
        json!({
            "cluster": "prod-1", "name": "Container.Quarantined", "level": "Info",
            "reported_at": reported, "host_name": "worker-01", "workload_name": "checkout-1",
            "workload_domain": "payments", "id": "nv-quarantine-1",
        }),
    ]);
    assert_eq!(events.len(), 3);

    let result = connections(&server)
        .receive_pushed_alerts(server.project, connection, events)
        .await?;
    assert_eq!((result.rows.len(), result.detections), (3, 1));
    let cases = server.rows(CASES).await?;
    assert_eq!(cases.len(), 1, "{cases:?}");
    assert!(cases[0]["entities"]
        .to_string()
        .contains("payments/checkout-1"));
    let hosts = server
        .rows(
            r#"SELECT to_jsonb("entityValue") FROM "SecurityEntityRisk"
               WHERE "entityType" = 'Host' ORDER BY "entityValue""#,
        )
        .await?;
    assert_eq!(hosts, [json!("worker-01"), json!("worker-02")]);
    Ok(())
}

#[tokio::test]
async fn crowdsec_ban_on_an_own_address_stamps_finding_and_opens_high_case() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server
        .connect(
            "crowdsec",
            json!({ "lapiUrl": "https://lapi.example.com:8080", "blockIndicators": true }),
            json!({}),
        )
        .await?;
    // Even with Open Cases From set to Critical (or off), an own-address ban opens a High case!
    server
        .change(connection, r#""caseMinimumSeverity" = 'Critical'"#)
        .await?;

    // Protect 203.0.113.10 as a Protected Entity (record source: its name must be withheld on findings/cases).
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "projectId", "entityType", "value", "description",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'IP Address', '203.0.113.10', 'Secret gateway', 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(server.project)
    .execute(&server.pool)
    .await?;

    let incoming = normalized(&[
        // 1) Ban on protected own address 203.0.113.10 -> marked + High case opened!
        alert(
            "crowdsecurity/http-probing",
            "203.0.113.10",
            "11111111-1111-4111-8111-111111111101",
            json!({}),
        ),
        // 2) Ban on RFC1918 local address 10.20.30.40 with no record -> LocalRange excluded, NOT flagged!
        alert(
            "crowdsecurity/http-probing",
            "10.20.30.40",
            "11111111-1111-4111-8111-111111111102",
            json!({}),
        ),
        // 3) Simulated ban on own address 203.0.113.10 -> ignored!
        alert(
            "crowdsecurity/http-probing",
            "203.0.113.10",
            "11111111-1111-4111-8111-111111111103",
            json!({ "simulated": true }),
        ),
    ]);

    let result = connections(&server)
        .receive_pushed_alerts(server.project, connection, incoming)
        .await?;
    assert_eq!(result.rows.len(), 3);
    assert_eq!(result.own_address_bans, 1);

    // Check ClickHouse stored finding was stamped BEFORE insert.
    let stored = server.events().await?;
    let own_row = stored
        .iter()
        .find(|row| row["eventUid"] == json!("crowdsec:11111111-1111-4111-8111-111111111101"))
        .ok_or("own address finding missing from ClickHouse")?;
    assert_eq!(
        own_row["attributes"]["oneuptime.crowdsec.own_address"],
        json!("203.0.113.10")
    );
    assert_eq!(
        own_row["attributes"]["oneuptime.crowdsec.own_address.source"],
        json!("ProtectedEntity")
    );
    let reason = text(
        &own_row["attributes"],
        "oneuptime.crowdsec.own_address.reason",
    );
    assert!(
        reason.contains("203.0.113.10") && !reason.contains("Secret gateway"),
        "{reason}"
    );
    assert!(
        text(own_row, "message").starts_with("CrowdSec banned your own address 203.0.113.10."),
        "{}",
        text(own_row, "message")
    );

    // Check High-severity case was opened with rule name and lift instructions.
    let cases = server.rows(CASES).await?;
    assert_eq!(cases.len(), 1, "{cases:?}");
    assert_eq!(
        text(&cases[0], "title"),
        "CrowdSec banned your own address 203.0.113.10"
    );
    let description = text(&cases[0], "description");
    assert!(
        description.contains("Lift CrowdSec's Ban")
            && description.contains("sudo cscli decisions delete --ip 203.0.113.10")
            && description
                .contains("sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10"),
        "{description}"
    );

    let detections = server
        .rows(r#"SELECT to_jsonb(d) FROM "SecurityDetection" d ORDER BY "createdAt""#)
        .await?;
    assert_eq!(detections.len(), 1);
    assert_eq!(
        text(&detections[0], "ruleName"),
        "CrowdSec banned your own address"
    );
    assert_eq!(text(&detections[0], "severity"), "High");
    Ok(())
}
