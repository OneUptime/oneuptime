//! A network device's diagnostics and a probe's packet captures, asked for through the generic
//! CRUD API with the server's hooks: what Node's services refused is refused with their words,
//! a new one is saved Pending with what the probe needs filled in and nothing a result would
//! write, its probe is told (its pending-work hint in the cache), and a deleted capture's file
//! goes with it.

use crate::api::{id_of, message_of, Api, Res};
use axum::http::StatusCode;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_domain_core::probe_work_hooks::register_probe_work_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

/// A probe of `project` (or a global one when `None`), reporting `capability`.
async fn probe(api: &Api, project: Option<Uuid>, capability: Option<Value>) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "packetCaptureCapability", "version")
           VALUES ($1, $2, 'Probe', $3, '1.0.0', $4, $5, $6, 1)"#,
    )
    .bind(id)
    .bind(format!("key-{id}"))
    .bind(format!("probe-{id}"))
    .bind(project)
    .bind(project.is_none())
    .bind(capability)
    .execute(&api.pool)
    .await?;
    Ok(id)
}

/// The pending-work hint `probe` was left in `cache`.
async fn hint(cache: &LocalCacheBackend, probe: Uuid) -> Res<Value> {
    let raw = cache
        .get(&format!("probe-pending-work:{probe}"))
        .await?
        .unwrap_or_default();
    Ok(serde_json::from_str(&raw).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_diagnostic_is_filled_in_from_its_device_and_its_probe_is_told() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(64));
    let hooks_cache: Arc<dyn CacheBackend> = cache.clone();
    let api = or_skip!(
        Api::start(move |registry| register_probe_work_hooks(registry, Some(hooks_cache))).await?
    );
    let probe = probe(&api, Some(api.project), None).await?;
    let (status, device) = api
        .create(
            "network-device",
            json!({ "name": "Core switch", "hostname": " 10.0.0.5 ", "probeId": probe, "snmpVersion": "V2c", "snmpCommunityString": "public" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{device}");
    let device = id_of(&device);
    let (status, bare) = api
        .create(
            "network-device",
            json!({ "name": "No probe", "hostname": "10.0.0.6" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{bare}");
    let bare = id_of(&bare);
    let path = "network-device-diagnostic";

    for (data, message) in [
        (
            json!({ "diagnosticType": "Ping" }),
            "Network Device is required to run a diagnostic.",
        ),
        (
            json!({ "networkDeviceId": device, "diagnosticType": "Pings" }),
            "Diagnostic type must be one of: Ping, Traceroute, SNMP Walk.",
        ),
        (
            json!({ "networkDeviceId": bare, "diagnosticType": "Ping" }),
            "This device has no probe assigned. Assign one under Device → Settings and try again.",
        ),
        (
            json!({ "networkDeviceId": device, "diagnosticType": "SNMP Walk", "snmpWalkRootOid": "IF-MIB::ifTable" }),
            "The starting OID must be a numeric OID such as 1.3.6.1.2.1.1, not a MIB name.",
        ),
        (
            json!({ "networkDeviceId": bare, "diagnosticType": "SNMP Walk", "probeId": probe }),
            "This device has no SNMP credentials to walk it with. Add a community string or an SNMPv3 user in its Settings, or give it (or its site) an SNMP credential profile.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(
            path,
            json!({ "networkDeviceId": device, "diagnosticType": "Ping", "snmpWalkRootOid": "1.3.6.1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let row = sqlx::query(
        r#"SELECT "status", "hostname", "probeId", "snmpWalkRootOid" FROM "NetworkDeviceDiagnostic" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id_of(&created))?)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Pending");
    assert_eq!(
        row.try_get::<Option<String>, _>("hostname")?.as_deref(),
        Some("10.0.0.5")
    );
    assert_eq!(row.try_get::<Option<Uuid>, _>("probeId")?, Some(probe));
    assert_eq!(row.try_get::<Option<String>, _>("snmpWalkRootOid")?, None);
    assert_eq!(
        hint(&cache, probe).await?["flags"]["networkDeviceDiagnostics"],
        json!(true)
    );

    // A walk starts where it was asked to, and one walk at a time runs on a device.
    let (status, walk) = api
        .create(
            path,
            json!({ "networkDeviceId": device, "diagnosticType": "SNMP Walk", "snmpWalkRootOid": ".1.3.6.1.2.1.2" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{walk}");
    let root: Option<String> = sqlx::query_scalar(
        r#"SELECT "snmpWalkRootOid" FROM "NetworkDeviceDiagnostic" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id_of(&walk))?)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(root.as_deref(), Some("1.3.6.1.2.1.2"));
    let (status, body) = api
        .create(
            path,
            json!({ "networkDeviceId": device, "diagnosticType": "SNMP Walk" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This device is already being walked. Wait for that walk to finish, then walk it again."
    );

    // A global probe must refuse loopback/IMDS/metadata diagnostic targets right at create time.
    let global_probe = self::probe(&api, None, None).await?;
    for forbidden_host in ["169.254.169.254", "127.0.0.1", "metadata.google.internal"] {
        let (st, dev) = api
            .create(
                "network-device",
                json!({
                    "name": format!("Forbidden {forbidden_host}"),
                    "hostname": forbidden_host,
                    "probeId": global_probe
                }),
            )
            .await?;
        assert_eq!(st, StatusCode::OK, "{dev}");
        let dev_id = id_of(&dev);
        for dtype in ["Ping", "Traceroute"] {
            let (st, body) = api
                .create(
                    path,
                    json!({ "networkDeviceId": dev_id, "diagnosticType": dtype }),
                )
                .await?;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "global probe must refuse {dtype} on {forbidden_host}: {body}"
            );
            assert_eq!(
                message_of(&body),
                ou_domain_core::probe_work_hooks::diagnostics::GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE
            );
        }
    }

    // A probe that has a project is that project's own, whatever it is marked as: it reaches what
    // the project's network has, and no device of another project.
    let marked_probe_of = async |project: Uuid| -> Res<Uuid> {
        let id = self::probe(&api, Some(project), None).await?;
        sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = true WHERE "_id" = $1"#)
            .bind(id)
            .execute(&api.pool)
            .await?;
        Ok(id)
    };
    let own = marked_probe_of(api.project).await?;
    let theirs = marked_probe_of(api.other_project().await?).await?;
    let (status, device) = api
        .create(
            "network-device",
            json!({ "name": "Loopback", "hostname": "127.0.0.1", "probeId": own }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{device}");
    let ping = json!({ "networkDeviceId": id_of(&device), "diagnosticType": "Ping" });
    let ping_from = |probe: Uuid| {
        let mut ping = ping.clone();
        ping["probeId"] = json!(probe);
        ping
    };
    for data in [ping.clone(), ping_from(own)] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{data}: {body}");
    }
    let (status, body) = api.create(path, ping_from(theirs)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        format!("This network device diagnostic references records that are not in this project: Probe \"{theirs}\". Please pick values from this project and try again.")
    );
    Ok(())
}

#[tokio::test]
async fn a_capture_is_checked_against_what_its_probe_reported() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(64));
    let hooks_cache: Arc<dyn CacheBackend> = cache.clone();
    let api = or_skip!(
        Api::start(move |registry| register_probe_work_hooks(registry, Some(hooks_cache))).await?
    );
    let capturing = probe(
        &api,
        Some(api.project),
        Some(json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "interfaces": [{ "name": "eth0", "addresses": ["10.0.0.2/24"] }, { "name": "any" }],
            "limits": { "maxDurationInSeconds": 600 }
        })),
    )
    .await?;
    let silent = probe(&api, Some(api.project), None).await?;
    let path = "packet-capture";

    for (data, message) in [
        (
            json!({ "probeId": silent, "interfaceName": "eth0" }),
            "This probe has not said whether it can capture packets. Update it to the latest version, then turn packet capture on with PROBE_PACKET_CAPTURE_ENABLED=true.",
        ),
        (
            json!({ "probeId": capturing, "interfaceName": "wlan0" }),
            "This probe has no network interface named \"wlan0\". Pick one of the interfaces it reported.",
        ),
        (
            json!({ "probeId": capturing, "interfaceName": "eth0", "bpfFilter": "host 10.0.0.5; rm" }),
            "The filter can't contain \";\". A BPF filter is written with letters, numbers, spaces and . : / ( ) [ ] ! & | < > = + - * % ^ _",
        ),
        (
            json!({ "probeId": capturing, "interfaceName": "eth0", "bpfFilter": "tcp and" }),
            "The filter ends with \"and\": add what should follow it.",
        ),
        (
            json!({ "probeId": capturing, "interfaceName": "eth0", "maxDurationInSeconds": 900 }),
            "This probe allows captures of at most 10 minutes.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(
            path,
            json!({ "probeId": capturing, "interfaceName": " eth0 ", "bpfFilter": "  host   10.0.0.5  " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let capture = Uuid::parse_str(&id_of(&created))?;
    let row = sqlx::query(
        r#"SELECT "name", "interfaceName", "bpfFilter", "status", "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB"
           FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(capture)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("name")?.as_deref(),
        Some("eth0: host 10.0.0.5")
    );
    assert_eq!(row.try_get::<String, _>("interfaceName")?, "eth0");
    assert_eq!(
        row.try_get::<Option<String>, _>("bpfFilter")?.as_deref(),
        Some("host 10.0.0.5")
    );
    assert_eq!(row.try_get::<String, _>("status")?, "Pending");
    assert_eq!(row.try_get::<i32, _>("maxDurationInSeconds")?, 60);
    assert_eq!(row.try_get::<i32, _>("maxPackets")?, 100_000);
    assert_eq!(row.try_get::<i32, _>("maxFileSizeInMB")?, 10);
    assert_eq!(
        hint(&cache, capturing).await?["flags"]["packetCaptures"],
        json!(true)
    );

    // Two at a time per probe.
    let (status, second) = api
        .create(
            path,
            json!({ "probeId": capturing, "interfaceName": "any" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    let (status, body) = api
        .create(
            path,
            json!({ "probeId": capturing, "interfaceName": "any" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This probe is already running 2 packet captures. Wait for one to finish, or stop one, and try again."
    );

    // A deleted capture's file goes with it.
    let file = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "name", "file", "fileType", "slug", "isPublic", "version")
           VALUES ($1, 'capture.pcap', '\x00'::bytea, 'application/vnd.tcpdump.pcap', $2, false, 1)"#,
    )
    .bind(file)
    .bind(format!("capture-{file}"))
    .execute(&api.pool)
    .await?;
    sqlx::query(r#"UPDATE "PacketCapture" SET "fileId" = $2 WHERE "_id" = $1"#)
        .bind(capture)
        .bind(file)
        .execute(&api.pool)
        .await?;
    let (status, body) = api.delete(path, &capture.to_string()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let files: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "File" WHERE "_id" = $1"#)
        .bind(file)
        .fetch_one(&api.pool)
        .await?;
    assert_eq!(files, 0, "the capture's file was deleted with it");
    Ok(())
}
