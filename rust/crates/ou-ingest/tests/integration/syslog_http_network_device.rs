//! Syslog posted to `/syslog/v1/logs` by a relay or a server is stored on the network device it
//! names, and a format with no mark of its own is read with that device's maker, as Node's
//! `SyslogIngestService.readVendorMessage` did (#15059): the device is found by what the line says
//! (a MAC address, a serial number, an address or a name one device of the project has), its
//! attributes put the log on the device's pages, and a server's sshd line is no network event.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_db_pg::testing::fresh_pool;
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const NODE_SAMPLES: &str =
    include_str!("../../../ou-network-events/tests/fixtures/node_syslog_samples.json");

/// The samples of Node's `SyslogVendorSamples.ts` that it read with a device vendor: RouterOS,
/// Cambium and AOS-Switch lines with no mark of their own.
fn samples_with_a_device_vendor() -> Result<Vec<Value>, Box<dyn Error + Send + Sync>> {
    let all: Vec<Value> = serde_json::from_str(NODE_SAMPLES)?;
    let samples: Vec<Value> = all
        .into_iter()
        .filter(|sample| sample["deviceVendor"].is_string())
        .collect();
    assert_eq!(samples.len(), 3);
    Ok(samples)
}

async fn project(pool: &PgPool) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P15059', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p15059-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

struct Device<'a> {
    name: &'a str,
    hostname: &'a str,
    vendor: Option<&'a str>,
    mac_address: Option<&'a str>,
}

async fn device(
    pool: &PgPool,
    project_id: Uuid,
    device: Device<'_>,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "vendor", "macAddress")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(device.name)
    .bind(format!("device-{id}"))
    .bind(device.hostname)
    .bind(device.vendor)
    .bind(device.mac_address)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Posts `lines` to `/syslog/v1/logs` and answers the stored logs' attributes, by body.
async fn post_lines(
    pool: &PgPool,
    project_id: Uuid,
    lines: &[&str],
) -> Result<Vec<(String, Map<String, Value>)>, Box<dyn Error + Send + Sync>> {
    let (mut state, store, buffer, _, _) = TelemetryState::in_memory();
    state.pg_pool = Some(pool.clone());
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-15059",
        project_id.to_string(),
        "syslog-15059",
    ));
    let app = secondary::router(state);
    let response = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/syslog/v1/logs")
                .header("x-oneuptime-token", "syslog-15059")
                .body(Body::from(lines.join("\n")))?,
        )
        .await?;
    let status = response.status();
    let answer: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({ "ingested": lines.len() }));
    Ok(buffer
        .rows_for_table("LogItemV3")
        .iter()
        .map(|row| {
            (
                row["body"].as_str().unwrap_or("").to_string(),
                row["attributes"].as_object().cloned().unwrap_or_default(),
            )
        })
        .collect())
}

fn attributes_of<'a>(
    logs: &'a [(String, Map<String, Value>)],
    body: &str,
) -> Result<&'a Map<String, Value>, Box<dyn Error + Send + Sync>> {
    logs.iter()
        .find(|(logged, _)| logged == body)
        .map(|(_, attributes)| attributes)
        .ok_or_else(|| format!("no log of {body:?} in {logs:#?}").into())
}

fn text<'a>(attributes: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    attributes.get(key).and_then(Value::as_str)
}

#[tokio::test]
async fn an_unmarked_line_is_stored_on_the_device_it_names_and_read_with_its_maker() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let samples = samples_with_a_device_vendor()?;

    // A device of the sample's maker for each, known by what the line's header names: an
    // address ("10.1.1.5") or a name ("MikroTik", "E400-AABBCC").
    let mut lines = Vec::new();
    let mut devices = Vec::new();
    for sample in &samples {
        let header_hostname = sample["input"]["hostname"].as_str().unwrap_or("");
        let id = device(
            &pool,
            project_id,
            Device {
                name: header_hostname,
                hostname: header_hostname,
                vendor: sample["deviceVendor"].as_str(),
                mac_address: None,
            },
        )
        .await?;
        lines.push(sample["line"].as_str().unwrap_or(""));
        devices.push(id);
    }
    // The same AOS-Switch line from an address no device has: nobody's maker is known.
    lines.push("<14>Jan  7 20:22:34 10.1.1.77 ports: port A12 is now off-line again");

    let logs = post_lines(&pool, project_id, &lines).await?;
    for (sample, device_id) in samples.iter().zip(&devices) {
        let name = sample["name"].as_str().unwrap_or("");
        let attributes = attributes_of(&logs, sample["input"]["message"].as_str().unwrap_or(""))?;
        assert_eq!(
            text(attributes, "networkDevice.id"),
            Some(device_id.to_string().as_str()),
            "{name}"
        );
        let header_hostname = sample["input"]["hostname"].as_str().unwrap_or("");
        assert_eq!(
            text(attributes, "networkDevice.name"),
            Some(header_hostname),
            "{name}"
        );
        // Every attribute Node's normalizer gave the line, with its device's maker.
        let expected = sample["normalized"]["attributes"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(!expected.is_empty(), "{name}");
        for (key, value) in &expected {
            assert_eq!(
                attributes.get(key),
                Some(value),
                "{name}: {key}\n{attributes:#?}"
            );
        }
        assert_eq!(
            text(attributes, "event.device"),
            Some(header_hostname),
            "{name}: the event names its device"
        );
    }
    let matched_by: Vec<Option<&str>> = devices
        .iter()
        .map(|id| {
            logs.iter()
                .map(|(_, attributes)| attributes)
                .find(|attributes| {
                    text(attributes, "networkDevice.id") == Some(id.to_string().as_str())
                })
                .and_then(|attributes| text(attributes, "syslog.matchedBy"))
        })
        .collect();
    assert_eq!(
        matched_by,
        [Some("address"), Some("hostname"), Some("hostname")]
    );

    let unknown = attributes_of(&logs, "port A12 is now off-line again")?;
    for key in [
        "networkDevice.id",
        "syslog.matchedBy",
        "syslog.parser",
        "event.name",
    ] {
        assert_eq!(unknown.get(key), None, "{key}: {unknown:#?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_controllers_line_is_stored_on_the_access_point_it_names_by_its_mac_address() -> TestResult
{
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let ap_id = device(
        &pool,
        project_id,
        Device {
            name: "lobby-ap",
            hostname: "10.1.1.9",
            vendor: None,
            mac_address: Some("00:24:D7:AB:FB:3C"),
        },
    )
    .await?;
    let logs = post_lines(
        &pool,
        project_id,
        &["<14>May 23 21:15:20 controller CEF:0|Acme|WLC|1.0|100|Client joined|3|dvcmac=00-24-d7-ab-fb-3c dvchost=lobby"],
    )
    .await?;
    let (_, by_mac) = logs.first().ok_or("one log")?;
    assert_eq!(
        text(by_mac, "networkDevice.id"),
        Some(ap_id.to_string().as_str())
    );
    assert_eq!(text(by_mac, "networkDevice.name"), Some("lobby-ap"));
    assert_eq!(text(by_mac, "syslog.matchedBy"), Some("mac-address"));
    Ok(())
}

#[tokio::test]
async fn a_servers_sshd_line_keeps_its_event_name_but_is_no_network_event() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let gateway_id = device(
        &pool,
        project_id,
        Device {
            name: "edge-gw",
            hostname: "edge-gw.example.com",
            vendor: None,
            mac_address: None,
        },
    )
    .await?;

    let logs = post_lines(
        &pool,
        project_id,
        &[
            "<38>1 2026-12-11T22:00:00Z web-1 sshd 4321 - - Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2",
            "<38>1 2026-12-11T22:00:01Z edge-gw sshd 4321 - - Failed password for invalid user root from 192.0.2.11 port 51235 ssh2",
        ],
    )
    .await?;

    // From a server: the event's name and its fields stay, without the network's domain, so it
    // is not listed among what happened on the network.
    let server = attributes_of(
        &logs,
        "Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2",
    )?;
    assert_eq!(text(server, "event.name"), Some("auth.login_failed"));
    assert_eq!(text(server, "user.name"), Some("admin"));
    assert_eq!(text(server, "syslog.parser"), Some("linux"));
    assert_eq!(server.get("event.domain"), None, "{server:#?}");
    assert_eq!(server.get("event.device"), None, "{server:#?}");
    assert_eq!(server.get("networkDevice.id"), None, "{server:#?}");

    // From a network device, matched by the name it was registered by: a network event on it.
    let gateway = attributes_of(
        &logs,
        "Failed password for invalid user root from 192.0.2.11 port 51235 ssh2",
    )?;
    assert_eq!(
        text(gateway, "networkDevice.id"),
        Some(gateway_id.to_string().as_str())
    );
    assert_eq!(text(gateway, "syslog.matchedBy"), Some("hostname"));
    assert_eq!(text(gateway, "event.domain"), Some("network"));
    assert_eq!(text(gateway, "event.name"), Some("auth.login_failed"));
    assert_eq!(text(gateway, "event.device"), Some("edge-gw"));
    Ok(())
}
