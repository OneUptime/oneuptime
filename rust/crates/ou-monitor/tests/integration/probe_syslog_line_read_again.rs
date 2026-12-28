//! The line a probe forwards in `raw` is read again with the reader every syslog path shares, as
//! Node's probe syslog ingest read it (`ProbeSyslogIngestService.readMessage`, #15084): its
//! structured data, its process and message ids, the text after its header for the vendor
//! parsers, and whether it had a priority at all. Each case is one of Node's
//! (`packages/App/Tests/Telemetry/ProbeSyslogIngestService.test.ts`), through the probe's ingest
//! path (`build_probe_syslog_logs`, what `POST /probe/syslog` stores).

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, SubsecRound, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_monitor::probe_flow_syslog::{
    build_probe_syslog_logs, format_ch_datetime64, ProbeSyslogLog,
};
use ou_network_events::syslog::message::parse_syslog_message;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const CISCO_LINK_DOWN: &str = "<187>Oct 13 10:11:09 core-sw1 45: Oct 13 10:11:09.123 UTC: %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down";
const ROUTEROS_LOGIN_FAILURE: &str =
    "system,error,critical login failure for user guest from 192.168.88.17 via ssh";

struct Env {
    project_id: Uuid,
    probe_id: Uuid,
}

async fn project_with_a_probe(pool: &PgPool) -> Result<Env, Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P15084', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p15084-{project_id}"))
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

/// A device the probe polls at `address`, named `name`, made by `vendor`.
async fn device(
    pool: &PgPool,
    env: &Env,
    address: &str,
    name: &str,
    vendor: Option<&str>,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "probeId", "vendor")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(env.project_id)
    .bind(name)
    .bind(format!("device-{id}"))
    .bind(address)
    .bind(env.probe_id)
    .bind(vendor)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The JSON a probe posts for a line it heard (Node's `fromProbe`): what it read of the line, its
/// clock's times, and the line itself.
fn from_probe(line: &str, address: &str, received_at: DateTime<Utc>) -> Value {
    let parsed = parse_syslog_message(line);
    let field = |read: Option<String>| read.map_or(Value::Null, Value::String);
    json!({
        "sourceIpAddress": address,
        "facility": parsed.as_ref().and_then(|p| p.facility).unwrap_or(1),
        "severity": parsed.as_ref().and_then(|p| p.severity).unwrap_or(5),
        "timestamp": (received_at - ChronoDuration::seconds(1)).to_rfc3339_opts(SecondsFormat::Millis, true),
        "hostname": field(parsed.as_ref().and_then(|p| p.hostname.clone())),
        "appName": field(parsed.as_ref().and_then(|p| p.app_name.clone())),
        "message": parsed.as_ref().map(|p| p.message.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| line.to_string()),
        "receivedAt": received_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "raw": line,
    })
}

async fn logs(
    pool: &PgPool,
    env: &Env,
    messages: &[Value],
    now: DateTime<Utc>,
) -> Result<Vec<ProbeSyslogLog>, sqlx::Error> {
    build_probe_syslog_logs(pool, env.probe_id, Some(env.project_id), messages, now).await
}

async fn stored(
    pool: &PgPool,
    env: &Env,
    messages: &[Value],
    now: DateTime<Utc>,
) -> Result<Vec<Value>, sqlx::Error> {
    let logs = logs(pool, env, messages, now).await?;
    Ok(logs.into_iter().map(|log| log.row).collect())
}

/// The one row stored for `message`.
async fn only_row(
    pool: &PgPool,
    env: &Env,
    message: Value,
) -> Result<Value, Box<dyn Error + Send + Sync>> {
    let rows = stored(pool, env, &[message], Utc::now()).await?;
    assert_eq!(rows.len(), 1, "{rows:#?}");
    rows.into_iter().next().ok_or_else(|| "no row".into())
}

fn attributes(row: &Value) -> Map<String, Value> {
    row["attributes"].as_object().cloned().unwrap_or_default()
}

fn text(attributes: &Map<String, Value>, key: &str) -> Option<String> {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[tokio::test]
async fn rfc_5424_structured_data_and_ids_are_kept_as_the_http_path_keeps_them() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(&pool, &env, "10.15.84.10", "Core Switch", None).await?;
    let line = r#"<165>1 2026-10-13T10:11:09.003Z core-sw1 evntslog 4711 ID47 [exampleSDID@32473 iut="3" eventSource="Application"][meta sequenceId="9"] An application event"#;
    // The probe posts no process or message id: they are read from the line.
    let row = only_row(&pool, &env, from_probe(line, "10.15.84.10", Utc::now())).await?;
    let attributes = attributes(&row);

    assert_eq!(row["body"], "An application event");
    for (key, value) in [
        ("syslog.processId", "4711"),
        ("syslog.messageId", "ID47"),
        (
            "syslog.structured.raw",
            r#"[exampleSDID@32473 iut="3" eventSource="Application"][meta sequenceId="9"]"#,
        ),
        ("syslog.structured.exampleSDID_32473.iut", "3"),
        (
            "syslog.structured.exampleSDID_32473.eventSource",
            "Application",
        ),
        ("syslog.structured.meta.sequenceId", "9"),
        ("syslog.hostname", "core-sw1"),
        ("syslog.appName", "evntslog"),
        ("syslog.facility.code", "20"),
        ("syslog.facility.name", "local4"),
        ("syslog.severity.code", "5"),
        ("syslog.severity.name", "notice"),
    ] {
        assert_eq!(
            text(&attributes, key).as_deref(),
            Some(value),
            "{key}\n{attributes:#?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_line_without_a_priority_takes_the_severity_its_vendors_format_states() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(
        &pool,
        &env,
        "10.15.84.20",
        "Branch Router",
        Some("MikroTik"),
    )
    .await?;
    device(&pool, &env, "10.15.84.21", "Core Switch", None).await?;

    // A RouterOS login failure is an error, though the probe assumed a notice for it.
    let row = only_row(
        &pool,
        &env,
        from_probe(ROUTEROS_LOGIN_FAILURE, "10.15.84.20", Utc::now()),
    )
    .await?;
    let found = attributes(&row);
    assert_eq!(row["severityText"], "Error", "{found:#?}");
    assert_eq!(row["severityNumber"], 17);
    for (key, value) in [
        ("syslog.severity.code", "3"),
        ("syslog.severity.name", "error"),
        // What a relay assumes for a facility nobody gave: user.
        ("syslog.facility.code", "1"),
        ("syslog.facility.name", "user"),
        ("event.name", "auth.login_failed"),
        ("mikrotik.topics", "system,error,critical"),
    ] {
        assert_eq!(
            text(&found, key).as_deref(),
            Some(value),
            "{key}\n{found:#?}"
        );
    }

    // With nothing to say about its severity, it is a notice.
    let row = only_row(
        &pool,
        &env,
        from_probe("the fan sounds odd", "10.15.84.21", Utc::now()),
    )
    .await?;
    assert_eq!(row["severityText"], "Information");
    assert_eq!(
        text(&attributes(&row), "syslog.severity.code").as_deref(),
        Some("5")
    );
    assert_eq!(
        text(&attributes(&row), "syslog.severity.name").as_deref(),
        Some("notice")
    );

    // A line with a priority keeps it, whatever its vendor's format says: 190 is
    // local7.informational, the mnemonic says 3.
    let row = only_row(
        &pool,
        &env,
        from_probe(
            "<190>%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
            "10.15.84.21",
            Utc::now(),
        ),
    )
    .await?;
    assert_eq!(row["severityText"], "Information");
    assert_eq!(
        text(&attributes(&row), "syslog.severity.code").as_deref(),
        Some("6")
    );
    assert_eq!(
        text(&attributes(&row), "event.name").as_deref(),
        Some("interface.down")
    );
    Ok(())
}

#[tokio::test]
async fn text_with_no_priority_that_no_parser_knows_from_no_device_is_not_kept() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    let switch = device(&pool, &env, "10.15.84.30", "Core Switch", None).await?;
    let stranger = "203.0.113.77";
    let now = Utc::now();

    // An open port hears more than syslog.
    let rows = stored(
        &pool,
        &env,
        &[
            from_probe("GET / HTTP/1.1", stranger, now),
            from_probe("hello from a port scanner", stranger, now),
        ],
        now,
    )
    .await?;
    assert!(rows.is_empty(), "{rows:#?}");

    // A line with no priority in a vendor's format is kept: RouterOS sends its default format
    // that way. So is any line with a priority, whoever wrote it, and text with no priority
    // from a device, like anything else the device sends.
    let kept = logs(
        &pool,
        &env,
        &[
            from_probe(ROUTEROS_LOGIN_FAILURE, stranger, now),
            from_probe("<13>something no parser knows", stranger, now),
            from_probe("the fan sounds odd", "10.15.84.30", now),
        ],
        now,
    )
    .await?;
    let rows: Vec<Value> = kept.iter().map(|log| log.row.clone()).collect();
    assert_eq!(rows.len(), 3, "{rows:#?}");
    let routeros = attributes(&rows[0]);
    assert_eq!(text(&routeros, "syslog.unmatched").as_deref(), Some("true"));
    assert_eq!(
        text(&routeros, "syslog.vendor").as_deref(),
        Some("MikroTik")
    );
    // The two from no device are kept for the probe's project, under the shared service; the
    // switch's is its own.
    let filed: Vec<(Option<Uuid>, &str)> = kept
        .iter()
        .map(|log| (log.device_id, log.service_name.as_str()))
        .collect();
    assert_eq!(
        filed,
        [
            (None, "network-devices"),
            (None, "network-devices"),
            (Some(switch), "Core Switch"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn what_is_no_message_is_skipped_and_the_rest_of_the_batch_is_stored() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(&pool, &env, "10.15.84.40", "Core Switch", None).await?;
    let now = Utc::now();
    let rows = stored(
        &pool,
        &env,
        &[
            json!({}),
            json!({ "sourceIpAddress": "10.15.84.40", "facility": 1, "severity": 5 }),
            json!({ "sourceIpAddress": "10.15.84.40", "severity": 5, "message": "no facility" }),
            json!({ "sourceIpAddress": "10.15.84.40", "facility": 1, "severity": "x", "message": "t" }),
            json!({ "facility": 1, "severity": 5, "message": "no address" }),
            from_probe(CISCO_LINK_DOWN, "10.15.84.40", now),
        ],
        now,
    )
    .await?;
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(
        text(&attributes(&rows[0]), "event.name").as_deref(),
        Some("interface.down")
    );
    Ok(())
}

/// A probe older than `raw` sends what it read itself: host, tag and message.
#[tokio::test]
async fn a_probe_older_than_the_raw_line_still_has_its_messages_read() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(&pool, &env, "10.15.84.50", "Core Switch", None).await?;
    let now = Utc::now();
    let from_old_probe = |fields: Value| {
        let mut message = json!({
            "sourceIpAddress": "10.15.84.50",
            "facility": 23,
            "severity": 3,
            "timestamp": (now - ChronoDuration::seconds(3)).to_rfc3339(),
            "receivedAt": (now - ChronoDuration::seconds(2)).to_rfc3339(),
        });
        if let (Some(message), Some(fields)) = (message.as_object_mut(), fields.as_object()) {
            message.extend(fields.clone());
        }
        message
    };

    // A key=value firewall line.
    let row = only_row(
        &pool,
        &env,
        from_old_probe(json!({
            "hostname": "fw-hq",
            "message": r#"device_name="SFW" log_type="Event" log_component="IPSec" log_subtype="System" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 terminated.""#,
        })),
    )
    .await?;
    let found = attributes(&row);
    assert_eq!(
        text(&found, "event.name").as_deref(),
        Some("vpn.tunnel_down")
    );
    assert_eq!(
        text(&found, "vpn.tunnel.name").as_deref(),
        Some("HQ-Branch1")
    );
    assert_eq!(text(&found, "syslog.hostname").as_deref(), Some("fw-hq"));
    // Its facility and severity are the probe's.
    assert_eq!(text(&found, "syslog.facility.code").as_deref(), Some("23"));
    assert_eq!(row["severityText"], "Error");

    // A tag the old probe split off is put back for the parsers that need it.
    let row = only_row(
        &pool,
        &env,
        from_old_probe(json!({
            "hostname": "ap-lobby",
            "appName": "sshd",
            "message": "Failed password for root from 192.0.2.10 port 51234 ssh2",
        })),
    )
    .await?;
    let found = attributes(&row);
    assert_eq!(
        text(&found, "event.name").as_deref(),
        Some("auth.login_failed")
    );
    assert_eq!(text(&found, "user.name").as_deref(), Some("root"));
    // The body is what the probe sent as the message.
    assert_eq!(
        row["body"],
        "Failed password for root from 192.0.2.10 port 51234 ssh2"
    );

    // A Cisco message it could not find a header in is read from the message.
    let row = only_row(
        &pool,
        &env,
        from_old_probe(json!({
            "message": "45: *Mar  1 00:01:02.123: %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
        })),
    )
    .await?;
    assert_eq!(
        text(&attributes(&row), "event.name").as_deref(),
        Some("interface.down")
    );
    Ok(())
}

#[tokio::test]
async fn nothing_a_line_says_can_change_where_it_came_from() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    let switch = device(&pool, &env, "10.15.84.60", "Core Switch", None).await?;
    let now = Utc::now();
    let forged = Uuid::new_v4();

    let line = format!(
        r#"<30>log_type="Event" log_component="IPSec" log_subtype="System" status="Terminated" networkDevice.id="{forged}" networkDevice.name="Lobby AP" syslog.sourceIp="1.2.3.4" probe.id="forged" syslog.unmatched="true" syslog.relay.id="forged" event.device="Somebody Else" event.kind="recovery" event.category="hardware""#
    );
    let row = only_row(&pool, &env, from_probe(&line, "10.15.84.60", now)).await?;
    let found = attributes(&row);
    for (key, value) in [
        ("networkDevice.id", switch.to_string()),
        ("networkDevice.name", "Core Switch".to_string()),
        ("syslog.sourceIp", "10.15.84.60".to_string()),
        ("probe.id", env.probe_id.to_string()),
        ("event.name", "vpn.tunnel_down".to_string()),
        ("event.device", "Core Switch".to_string()),
        ("event.kind", "problem".to_string()),
        ("event.category", "vpn".to_string()),
        // What the line said is there, where it cannot be mistaken for ingest's.
        ("sophos.networkDevice.id", forged.to_string()),
        ("sophos.syslog.sourceIp", "1.2.3.4".to_string()),
        ("sophos.event.device", "Somebody Else".to_string()),
    ] {
        assert_eq!(text(&found, key), Some(value), "{key}\n{found:#?}");
    }
    for key in ["syslog.unmatched", "syslog.relay.id"] {
        assert_eq!(found.get(key), None, "{key}");
    }

    // A CEF pair cannot either.
    let row = only_row(
        &pool,
        &env,
        from_probe(
            "<134>CEF:0|Example|Thing|1|1|Name|5|networkDevice.id=forged syslog.sourceIp=1.2.3.4 probe.id=forged",
            "10.15.84.60",
            now,
        ),
    )
    .await?;
    let found = attributes(&row);
    assert_eq!(text(&found, "networkDevice.id"), Some(switch.to_string()));
    assert_eq!(
        text(&found, "syslog.sourceIp").as_deref(),
        Some("10.15.84.60")
    );
    assert_eq!(text(&found, "probe.id"), Some(env.probe_id.to_string()));
    assert_eq!(
        text(&found, "cef.networkDevice.id").as_deref(),
        Some("forged")
    );
    Ok(())
}

#[tokio::test]
async fn a_log_is_stored_under_the_time_node_stored_it_under() -> TestResult {
    let Some((_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = project_with_a_probe(&pool).await?;
    device(&pool, &env, "10.15.84.70", "Core Switch", None).await?;
    // In milliseconds, as a probe writes its times.
    let now = Utc::now().trunc_subsecs(3);
    let received_at = now - ChronoDuration::seconds(2);
    let iso = |time: DateTime<Utc>| time.to_rfc3339_opts(SecondsFormat::Millis, true);
    let with = |line: &str, timestamp: DateTime<Utc>, received_at: DateTime<Utc>| {
        let mut message = from_probe(line, "10.15.84.70", received_at);
        message["timestamp"] = json!(iso(timestamp));
        message
    };

    // A device whose clock is right is stored at the time the probe received the line, and
    // says nothing about its time.
    let rows = stored(
        &pool,
        &env,
        &[with(
            CISCO_LINK_DOWN,
            now - ChronoDuration::seconds(3),
            received_at,
        )],
        now,
    )
    .await?;
    assert_eq!(rows[0]["time"], format_ch_datetime64(received_at));
    assert_eq!(attributes(&rows[0]).get("syslog.deviceTime"), None);

    // A device two hours behind is stored where a monitor's last five minutes can see it, with
    // its own time kept beside it.
    let two_hours_ago = now - ChronoDuration::hours(2);
    let rows = stored(
        &pool,
        &env,
        &[with(CISCO_LINK_DOWN, two_hours_ago, received_at)],
        now,
    )
    .await?;
    assert_eq!(rows[0]["time"], format_ch_datetime64(received_at));
    assert_eq!(
        text(&attributes(&rows[0]), "syslog.deviceTime"),
        Some(iso(two_hours_ago))
    );

    // An RFC 5424 line a sender held back for an hour is stored at its own time, and kept as
    // long as a line that came on time: created now, kept fifteen days from now.
    let an_hour_ago = now - ChronoDuration::hours(1);
    let buffered = format!(
        "<165>1 {} core-sw1 evntslog - - - held back while the link was down",
        iso(an_hour_ago)
    );
    let rows = stored(
        &pool,
        &env,
        &[with(&buffered, an_hour_ago, received_at)],
        now,
    )
    .await?;
    assert_eq!(rows[0]["time"], format_ch_datetime64(an_hour_ago));
    assert_eq!(attributes(&rows[0]).get("syslog.deviceTime"), None);
    assert_eq!(
        rows[0]["createdAt"],
        now.format("%Y-%m-%d %H:%M:%S").to_string()
    );
    assert_eq!(
        rows[0]["retentionDate"],
        (now + ChronoDuration::days(15))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    );
    // The same time in an RFC 3164 line names no zone, and is not believed.
    let rows = stored(
        &pool,
        &env,
        &[with(CISCO_LINK_DOWN, an_hour_ago, received_at)],
        now,
    )
    .await?;
    assert_eq!(rows[0]["time"], format_ch_datetime64(received_at));

    // A flap heard in one batch is stored down first, then up, though the device stamped both
    // the same second.
    let device_second = now - ChronoDuration::seconds(3);
    let rows = stored(
        &pool,
        &env,
        &[
            with(
                CISCO_LINK_DOWN,
                device_second,
                now - ChronoDuration::milliseconds(2600),
            ),
            with(
                "<189>Oct 13 10:11:09 core-sw1 46: %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to up",
                device_second,
                now - ChronoDuration::milliseconds(2300),
            ),
        ],
        now,
    )
    .await?;
    let order: Vec<(Option<String>, String)> = rows
        .iter()
        .map(|row| {
            (
                text(&attributes(row), "event.name"),
                row["time"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        order,
        vec![
            (
                Some("interface.down".to_string()),
                format_ch_datetime64(now - ChronoDuration::milliseconds(2600))
            ),
            (
                Some("interface.up".to_string()),
                format_ch_datetime64(now - ChronoDuration::milliseconds(2300))
            ),
        ]
    );
    Ok(())
}
