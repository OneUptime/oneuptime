//! A syslog line in a format with no mark of its own - RouterOS without topics, Cambium
//! Enterprise Wi-Fi without its mnemonic, AOS-Switch without the event number - is read with the
//! maker of the network device it came from, as Node's probe syslog ingest read it
//! (`normalizedForDevice` in `ProbeSyslogIngestService.ts`, #15059).
//!
//! Each sample of Node's `SyslogVendorSamples.ts` that carries a device vendor goes through the
//! probe's ingest path (`build_probe_syslog_logs`, what `POST /probe/syslog` stores)
//! from a device of that maker, and is stored with the event and the attributes Node gave it
//! (`ou-network-events/tests/fixtures/node_syslog_samples.json`, written by running Node's code).

use chrono::Utc;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::probe_flow_syslog::build_probe_syslog_logs;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const NODE_SAMPLES: &str =
    include_str!("../../../ou-network-events/tests/fixtures/node_syslog_samples.json");

struct Sample {
    name: String,
    line: String,
    device_vendor: String,
    input: Value,
    normalized: Value,
}

/// The samples Node read with a device vendor.
fn samples_with_a_device_vendor() -> Result<Vec<Sample>, Box<dyn Error + Send + Sync>> {
    let all: Vec<Value> = serde_json::from_str(NODE_SAMPLES)?;
    let samples: Vec<Sample> = all
        .into_iter()
        .filter_map(|sample| {
            let device_vendor = sample["deviceVendor"].as_str()?.to_string();
            Some(Sample {
                name: sample["name"].as_str()?.to_string(),
                line: sample["line"].as_str()?.to_string(),
                device_vendor,
                input: sample["input"].clone(),
                normalized: sample["normalized"].clone(),
            })
        })
        .collect();
    // RouterOS, Cambium and AOS-Switch: the three formats with no mark of their own.
    let parsers: Vec<&str> = samples
        .iter()
        .filter_map(|sample| sample.normalized["parserId"].as_str())
        .collect();
    assert_eq!(
        parsers,
        [
            "aruba-aos-switch",
            "mikrotik-routeros",
            "cambium-enterprise-wifi"
        ]
    );
    Ok(samples)
}

/// The message as the probe posts it. The probe's RFC 3164 reader takes a tag up to a colon as
/// the app name and the rest as the message; a line with no such tag is all message
/// (`ou_probe::receivers::syslog::parse_syslog_line`).
fn probe_message(sample: &Sample, source_ip: &str) -> Value {
    let text = |key: &str| sample.input[key].as_str().unwrap_or("").to_string();
    let (app_name, message) =
        if text("content") == format!("{}: {}", text("appName"), text("message")) {
            (Value::String(text("appName")), text("message"))
        } else {
            (Value::Null, text("content"))
        };
    let priority: u64 = sample
        .line
        .strip_prefix('<')
        .and_then(|rest| rest.split('>').next())
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(14);
    json!({
        "sourceIpAddress": source_ip,
        "facility": priority / 8,
        "severity": priority % 8,
        "hostname": text("hostname"),
        "appName": app_name,
        "message": message,
        "raw": sample.line,
        "receivedAt": Utc::now().to_rfc3339(),
    })
}

struct Env {
    project_id: Uuid,
    probe_id: Uuid,
}

async fn project_with_a_probe(pool: &PgPool) -> Result<Env, Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P15059', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p15059-{project_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
           VALUES ($1, 1, $2, 'Site Probe', $3, 'site-probe-key', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("site-probe-{probe_id}"))
    .execute(pool)
    .await?;
    Ok(Env {
        project_id,
        probe_id,
    })
}

/// A device the probe polls at `address`, with what may say who made it.
async fn device(
    pool: &PgPool,
    env: &Env,
    address: &str,
    vendor: Option<&str>,
    sys_object_id: Option<&str>,
    sys_descr: Option<&str>,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "probeId",
            "vendor", "sysObjectId", "sysDescr")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
    )
    .bind(id)
    .bind(env.project_id)
    .bind(format!("Device {address}"))
    .bind(format!("device-{id}"))
    .bind(address)
    .bind(env.probe_id)
    .bind(vendor)
    .bind(sys_object_id)
    .bind(sys_descr)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The one row the probe's ingest path stores for `message`.
async fn stored_row(
    pool: &PgPool,
    env: &Env,
    message: Value,
) -> Result<Map<String, Value>, Box<dyn Error + Send + Sync>> {
    let rows = build_probe_syslog_logs(
        pool,
        env.probe_id,
        Some(env.project_id),
        &[message],
        Utc::now(),
    )
    .await?
    .into_iter()
    .map(|log| log.row)
    .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    rows.into_iter()
        .next()
        .and_then(|row| row["attributes"].as_object().cloned())
        .ok_or_else(|| "the row has no attributes".into())
}

/// Every attribute Node's normalizer gave the sample, on the stored log.
fn assert_read_as_node_read(attributes: &Map<String, Value>, sample: &Sample, how: &str) {
    let expected = sample.normalized["attributes"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(!expected.is_empty(), "{}", sample.name);
    for (key, value) in &expected {
        assert_eq!(
            attributes.get(key),
            Some(value),
            "{} ({how}): {key}\n{attributes:#?}",
            sample.name
        );
    }
    assert_eq!(
        attributes.get("event.name"),
        sample.normalized.get("eventName"),
        "{} ({how})",
        sample.name
    );
}

fn assert_unread(attributes: &Map<String, Value>, sample: &Sample, how: &str) {
    for key in [
        "event.name",
        "event.domain",
        "syslog.parser",
        "syslog.vendor",
    ] {
        assert_eq!(
            attributes.get(key),
            None,
            "{} ({how}): {key}\n{attributes:#?}",
            sample.name
        );
    }
}

#[tokio::test]
async fn each_unmarked_line_is_read_with_its_devices_maker() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    let samples = samples_with_a_device_vendor()?;

    for (index, sample) in samples.iter().enumerate() {
        // The maker as the device's Vendor says it, as Node's samples give it.
        let address = format!("10.15.59.{}", index + 1);
        let device_id = device(
            &pool,
            &env,
            &address,
            Some(&sample.device_vendor),
            None,
            None,
        )
        .await?;
        let attributes = stored_row(&pool, &env, probe_message(sample, &address)).await?;
        assert_read_as_node_read(&attributes, sample, "its Vendor");
        assert_eq!(
            attributes.get("networkDevice.id"),
            Some(&json!(device_id.to_string()))
        );
        assert_eq!(
            attributes.get("event.device"),
            Some(&json!(format!("Device {address}"))),
            "{}: the event names the device it is about",
            sample.name
        );
    }

    // A device with no Vendor is known by the maker its sysObjectID belongs to...
    for (index, (sample, sys_object_id)) in samples
        .iter()
        .zip([
            // HPE's arc: an Aruba 3810M (an AOS-Switch).
            "1.3.6.1.4.1.11.2.3.7.11.181",
            "1.3.6.1.4.1.14988.1",
            "1.3.6.1.4.1.17713.22.1",
        ])
        .enumerate()
    {
        let address = format!("10.15.60.{}", index + 1);
        device(&pool, &env, &address, None, Some(sys_object_id), None).await?;
        let attributes = stored_row(&pool, &env, probe_message(sample, &address)).await?;
        assert_read_as_node_read(&attributes, sample, "its sysObjectID");
    }

    // ...and by what its system description says.
    for (index, (sample, sys_descr)) in samples
        .iter()
        .zip([
            "ProCurve J9772A 2530-48G-PoEP Switch, revision YA.16.10.0012",
            "RouterOS RB4011iGS+",
            "Cambium Networks cnPilot E400",
        ])
        .enumerate()
    {
        let address = format!("10.15.61.{}", index + 1);
        device(&pool, &env, &address, None, None, Some(sys_descr)).await?;
        let attributes = stored_row(&pool, &env, probe_message(sample, &address)).await?;
        assert_read_as_node_read(&attributes, sample, "its sysDescr");
    }
    Ok(())
}

#[tokio::test]
async fn an_unmarked_line_from_no_device_of_its_maker_is_stored_unread() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    let samples = samples_with_a_device_vendor()?;

    for (index, sample) in samples.iter().enumerate() {
        // A device nothing says the maker of.
        let address = format!("10.15.62.{}", index + 1);
        device(&pool, &env, &address, None, None, None).await?;
        let attributes = stored_row(&pool, &env, probe_message(sample, &address)).await?;
        assert_unread(&attributes, sample, "a device of no known maker");

        // A device of another maker.
        let address = format!("10.15.63.{}", index + 1);
        device(&pool, &env, &address, Some("Juniper Networks"), None, None).await?;
        let attributes = stored_row(&pool, &env, probe_message(sample, &address)).await?;
        assert_unread(&attributes, sample, "a device of another maker");

        // No device: the line is the project's, and nobody's maker is known.
        let attributes = stored_row(
            &pool,
            &env,
            probe_message(sample, &format!("10.15.64.{}", index + 1)),
        )
        .await?;
        assert_eq!(attributes.get("syslog.unmatched"), Some(&json!("true")));
        assert_unread(&attributes, sample, "no device");
    }
    Ok(())
}

#[tokio::test]
async fn a_line_a_parser_knows_by_its_own_mark_is_not_read_again() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    // A Cisco line relayed by a MikroTik router stays Cisco's: only a line no parser knows is
    // read again with the device's maker.
    device(&pool, &env, "10.15.65.1", Some("MikroTik"), None, None).await?;
    let attributes = stored_row(
        &pool,
        &env,
        json!({
            "sourceIpAddress": "10.15.65.1",
            "facility": 23,
            "severity": 3,
            "hostname": "core-sw-1",
            "appName": "%LINK-3-UPDOWN",
            "message": "Interface GigabitEthernet1/0/3, changed state to down",
            "receivedAt": Utc::now().to_rfc3339(),
        }),
    )
    .await?;
    assert_eq!(attributes.get("syslog.parser"), Some(&json!("cisco")));
    assert_eq!(attributes.get("event.name"), Some(&json!("interface.down")));
    assert_eq!(
        attributes.get("network.interface.name"),
        Some(&json!("GigabitEthernet1/0/3"))
    );
    Ok(())
}

/// A line a probe forwards is stored under Node's keys (`SyslogAttribute`): its process and
/// message ids as `syslog.processId` and `syslog.messageId`, its severity and facility named as
/// Node named them, and stored with the log severity Node gave a notice: Information, 10.
#[tokio::test]
async fn a_forwarded_line_is_stored_under_node_keys() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(&pool, &env, "10.15.85.1", None, None, None).await?;
    let message = json!({
        "sourceIpAddress": "10.15.85.1",
        "facility": 20,
        "severity": 5,
        "hostname": "edge-1",
        "appName": "evntslog",
        "procId": "1234",
        "msgId": "ID47",
        "message": "An application event",
        "raw": "<165>1 2026-12-11T22:14:15.003Z edge-1 evntslog 1234 ID47 - An application event",
        "receivedAt": Utc::now().to_rfc3339(),
    });
    let rows = build_probe_syslog_logs(
        &pool,
        env.probe_id,
        Some(env.project_id),
        &[message],
        Utc::now(),
    )
    .await?
    .into_iter()
    .map(|log| log.row)
    .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    let attributes = row["attributes"]
        .as_object()
        .ok_or("the row has attributes")?;
    for (key, value) in [
        ("syslog.processId", "1234"),
        ("syslog.messageId", "ID47"),
        ("syslog.hostname", "edge-1"),
        ("syslog.appName", "evntslog"),
        ("syslog.sourceIp", "10.15.85.1"),
        ("syslog.facility.code", "20"),
        ("syslog.facility.name", "local4"),
        ("syslog.severity.code", "5"),
        ("syslog.severity.name", "notice"),
    ] {
        assert_eq!(
            attributes.get(key),
            Some(&json!(value)),
            "{key}\n{attributes:#?}"
        );
    }
    for key in ["syslog.procId", "syslog.msgId"] {
        assert_eq!(attributes.get(key), None, "{key}");
    }
    assert_eq!(row["severityText"], "Information");
    assert_eq!(row["severityNumber"], 10);
    Ok(())
}

/// A line from an address two devices of the probe share is stored once for each of them, as
/// Node stored it; one from an address no device has is kept, unmatched, for the probe's project.
#[tokio::test]
async fn a_line_is_stored_for_each_device_at_its_address_and_kept_when_none_is() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    let first = device(&pool, &env, "10.15.84.1", None, None, None).await?;
    let second = device(&pool, &env, "10.15.84.1", None, None, None).await?;
    let line = |address: &str| {
        json!({
            "sourceIpAddress": address,
            "facility": 1,
            "severity": 6,
            "hostname": "shared-host",
            "message": "link up",
            "raw": "<14>Dec 11 22:00:01 shared-host link up",
            "receivedAt": Utc::now().to_rfc3339(),
        })
    };
    let logs = build_probe_syslog_logs(
        &pool,
        env.probe_id,
        Some(env.project_id),
        &[line("10.15.84.1"), line("10.15.84.99")],
        Utc::now(),
    )
    .await?;
    // Each device's under its own name's service; the unmatched one under the shared one.
    let mut filed: Vec<(Option<Uuid>, String)> = logs
        .iter()
        .map(|log| (log.device_id, log.service_name.clone()))
        .collect();
    filed.sort();
    let mut expected = vec![
        (Some(first), "Device 10.15.84.1".to_string()),
        (Some(second), "Device 10.15.84.1".to_string()),
        (None, "network-devices".to_string()),
    ];
    expected.sort();
    assert_eq!(filed, expected);
    for log in &logs {
        assert_eq!(log.project_id, env.project_id);
        let attributes = log.row["attributes"]
            .as_object()
            .ok_or("the row has attributes")?;
        let unmatched = log.device_id.is_none();
        assert_eq!(
            attributes.get("syslog.unmatched").is_some(),
            unmatched,
            "{attributes:#?}"
        );
        assert_eq!(
            attributes.get("networkDevice.id"),
            log.device_id
                .map(|id| Value::String(id.to_string()))
                .as_ref()
        );
        // What the probe's budget counts: the line as the device sent it.
        assert_eq!(
            log.counted_bytes,
            "<14>Dec 11 22:00:01 shared-host link up".len() as u64
        );
        // Found by the address it came from: no syslog.matchedBy, no relay.
        assert_eq!(attributes.get("syslog.matchedBy"), None);
        assert_eq!(attributes.get("syslog.relay.id"), None);
    }
    Ok(())
}
