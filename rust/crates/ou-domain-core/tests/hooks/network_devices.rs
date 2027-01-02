//! Links between devices, discovered devices, discovery scans and auto-import rules, written
//! through the generic CRUD API with the server's hooks.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_domain_core::network_rules::register_network_rule_hooks;
use ou_domain_core::network_sites::register_network_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

type TestResult = Res<()>;

async fn device(api: &Api, name: &str) -> Res<String> {
    let (status, created) = api
        .create(
            "network-device",
            json!({ "name": name, "hostname": format!("{name}.lan") }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(id_of(&created))
}

#[tokio::test]
async fn a_link_joins_two_devices_and_its_parent_is_one_of_them() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let (core, edge, other) = (
        device(&api, "core").await?,
        device(&api, "edge").await?,
        device(&api, "other").await?,
    );
    let path = "network-device-link";
    for (data, message) in [
        (
            json!({ "fromDeviceId": core }),
            "A link needs a device at each end.",
        ),
        (
            json!({ "fromDeviceId": core, "toDeviceId": core.to_uppercase() }),
            "A device cannot be linked to itself.",
        ),
        (
            json!({ "fromDeviceId": core, "toDeviceId": edge, "parentDeviceId": other }),
            "The parent device must be one of the two devices this link connects.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }
    let (status, created) = api
        .create(path, json!({ "fromDeviceId": core, "toDeviceId": edge, "parentDeviceId": core.to_uppercase() }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let link = id_of(&created);

    // Moving an end away from the declared parent leaves a parent the link no longer touches.
    let (status, body) = api
        .update(path, &link, json!({ "fromDeviceId": other }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "The parent device must be one of the two devices this link connects."
    );
    let (status, body) = api
        .update(path, &link, json!({ "toDeviceId": core }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(message_of(&body), "A device cannot be linked to itself.");
    // Clearing the parent with the move makes it a peer link again.
    let (status, body) = api
        .update(
            path,
            &link,
            json!({ "fromDeviceId": other, "parentDeviceId": null }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = sqlx::query(
        r#"SELECT "fromDeviceId", "parentDeviceId" FROM "NetworkDeviceLink" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&link)?)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        row.try_get::<Uuid, _>("fromDeviceId")?,
        Uuid::parse_str(&other)?
    );
    assert_eq!(row.try_get::<Option<Uuid>, _>("parentDeviceId")?, None);
    Ok(())
}

#[tokio::test]
async fn a_discovered_device_a_person_edits_is_marked_so_age_out_keeps_it() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let switch = Uuid::parse_str(&device(&api, "switch").await?)?;
    let endpoint = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "macAddress", "attachedNetworkDeviceId", "version")
           VALUES ($1, $2, '00:05:0b:b0:7f:fc', $3, 1)"#,
    )
    .bind(endpoint)
    .bind(api.project)
    .bind(switch)
    .execute(&api.pool)
    .await?;
    let edited_at = |api: &Api| {
        let pool = api.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
                r#"SELECT "editedAt" FROM "NetworkEndpoint" WHERE "_id" = $1"#,
            )
            .bind(endpoint)
            .fetch_one(&pool)
            .await
        }
    };
    // A classification keeps a device for as long as it has one: a change of it alone marks nothing.
    let (status, body) = api
        .update(
            "network-endpoint",
            &endpoint.to_string(),
            json!({ "classification": "Printer" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(edited_at(&api).await?, None);
    let (status, body) = api
        .update(
            "network-endpoint",
            &endpoint.to_string(),
            json!({ "vendor": "Sicom" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        edited_at(&api).await?.is_some(),
        "a person's change of the vendor marks the device"
    );
    Ok(())
}

#[tokio::test]
async fn an_auto_import_rule_needs_a_condition_an_interval_and_a_template_that_fits() -> TestResult
{
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let path = "network-device-auto-import-rule";
    for (data, message) in [
        (
            json!({ "name": "All" }),
            "At least one of Host IP Is In, System Name Pattern, System Description Pattern, or System Object ID Pattern is required.",
        ),
        (
            json!({ "name": "Bad IP", "ipMatchTarget": "10.0.0" }),
            "\"10.0.0\" is not a valid Host IP condition. Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66).",
        ),
        (
            json!({ "name": "Bad OID", "sysObjectIdPattern": "enterprises.9" }),
            "System Object ID Pattern must be an OID prefix (1.3.6.1.4.1.9) or a '*' wildcard OID pattern (1.3.6.1.4.1.9.*) — digits, dots and '*' only: enterprises.9",
        ),
        (
            json!({ "name": "Bad name", "sysNamePattern": "core-(" }),
            "System Name Pattern is neither a valid regular expression nor a '*' wildcard pattern, so it would never match: core-(",
        ),
        (
            json!({ "name": "Interval", "ipMatchTarget": "10.0.0.0/8", "pollingIntervalInMinutes": 3 }),
            "Pick how often devices are checked: every 1, 2, 5, 10, 15, 30 or 60 minutes.",
        ),
        (
            json!({ "name": "Criteria", "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [{ "field": "vendor", "operator": "Equals", "value": "x" }] } }),
            "Unsupported auto-import match condition: vendor",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    // A template no device's monitor can be made from: of another kind, or with steps that would
    // make every monitor of the rule fail.
    let ping =
        json!({ "data": { "monitorDestination": { "_type": "Hostname", "value": "device" } } });
    let mut ping_template = Uuid::nil();
    for (kind, step, message) in [
        ("DNS", Some(ping.clone()), Some("Pick a Network Device, Ping, IP, Port, NTP, Website, API or SSL Certificate monitor template: a monitor made from any other kind cannot check a device.")),
        ("Ping", None, Some("This monitor template has no steps, so a monitor made from it would check nothing. Add a step to the template, then pick it again.")),
        ("Port", Some(ping.clone()), Some("Every step of a Port monitor template must name the port it checks. Add the port to the template, then pick it again.")),
        (
            "Website",
            Some(json!({ "data": { "monitorDestination": { "_type": "URL", "value": "https://{{monitorSecrets.host}}/" } } })),
            Some("This template's URL names its host with a variable, which is read when the check runs, so each device's address cannot take its place. Write a host into the URL, such as https://device/, then pick it again."),
        ),
        ("Network Device", Some(ping.clone()), Some("Monitor template contains a Network Device step without Network Device configuration.")),
        ("Ping", Some(ping), None),
    ] {
        let id = Uuid::new_v4();
        let steps: Vec<Value> = step.into_iter().collect();
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
               VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
        )
        .bind(id)
        .bind(api.project)
        .bind(format!("{kind} template"))
        .bind(format!("template-{id}"))
        .bind(kind)
        .bind(json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } }))
        .execute(&api.pool)
        .await?;
        let Some(message) = message else {
            ping_template = id;
            continue;
        };
        let (status, body) = api
            .create(path, json!({ "name": kind, "ipMatchTarget": "10.0.0.0/8", "monitorTemplateId": id }))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {body}");
        assert_eq!(message_of(&body), message, "{kind}");
    }

    // A rule that can import hands the project's recent scan results back to the sweep.
    let probe = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId", "isGlobalProbe", "version") VALUES ($1, $2, 'P', $3, '1.0.0', $4, false, 1)"#)
        .bind(probe)
        .bind(format!("key-{probe}"))
        .bind(format!("p-{probe}"))
        .bind(api.project)
        .execute(&api.pool)
        .await?;
    let scan = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "projectId", "probeId", "cidr", "status", "completedAt", "autoImportProcessedAt", "version")
           VALUES ($1, $2, $3, '10.0.0.0/24', 'Completed', now(), now(), 1)"#,
    )
    .bind(scan)
    .bind(api.project)
    .bind(probe)
    .execute(&api.pool)
    .await?;
    let (status, created) = api
        .create(path, json!({ "name": "Stores", "ipMatchTarget": "10.0.0.0/8", "monitorTemplateId": ping_template, "pollingIntervalInMinutes": "10" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let processed: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        r#"SELECT "autoImportProcessedAt" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(scan)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        processed, None,
        "the scan's results were handed back to the sweep"
    );

    // An edit is checked as the rule will be after it.
    let rule = id_of(&created);
    let (status, body) = api
        .update(path, &rule, json!({ "ipMatchTarget": "" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "At least one of Host IP Is In, System Name Pattern, System Description Pattern, or System Object ID Pattern is required."
    );
    Ok(())
}

/// A save that has a scan repeat names an interval of at least 15 minutes, whether it makes the
/// scan, turns its repetition on or changes the interval. A scan with less from before that goes on
/// every 15 minutes, and the rest of it can be changed.
#[tokio::test]
async fn a_recurring_scan_is_saved_with_an_interval_of_at_least_15_minutes() -> TestResult {
    let api = or_skip!(Api::start(register_network_hooks).await?);
    let path = "network-device-discovery-scan";
    let probe = api.own_probe().await?;
    let scan = |is_recurring: bool, minutes: Value| {
        json!({
            "cidr": "10.0.0.0/24", "probeId": probe,
            "isRecurring": is_recurring, "rescanIntervalInMinutes": minutes,
        })
    };
    let refusal = "A recurring scan needs a Rescan Interval of at least 15 minutes.";
    let too_short = [
        json!(null),
        json!(""),
        json!(0),
        json!(-5),
        json!(14),
        json!("5"),
    ];
    let refused = too_short
        .clone()
        .map(|minutes| (scan(true, minutes), refusal));
    api.refuses_creates(path, &refused).await?;
    let unnamed = json!({ "cidr": "10.0.0.0/24", "probeId": probe, "isRecurring": true });
    api.refuses_creates(path, &[(unnamed, refusal)]).await?;

    // What a scan that runs once has as its interval counts from when it repeats.
    let id = id_of(&ok(api.create(path, scan(false, json!(5))).await?));
    let turned_on = json!({ "isRecurring": true });
    api.refuses_updates(path, &id, &[(turned_on, refusal)])
        .await?;
    let every_15 = json!({ "isRecurring": true, "rescanIntervalInMinutes": "15" });
    ok(api.update(path, &id, every_15).await?);
    let refused = too_short.map(|minutes| (json!({ "rescanIntervalInMinutes": minutes }), refusal));
    api.refuses_updates(path, &id, &refused).await?;

    // One that was saved with less, by a save of its whole form with another name.
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "rescanIntervalInMinutes" = 5, "status" = 'Completed', "completedAt" = '2026-12-25T08:00:00Z'"#,
    )
    .execute(&api.pool)
    .await?;
    let mut form = scan(true, json!(5));
    form["name"] = json!("Stores");
    ok(api.update(path, &id, form).await?);
    let saved = sqlx::query(
        r#"SELECT "name", "rescanIntervalInMinutes",
                  ("nextScanAt" = "completedAt" + INTERVAL '15 minutes') AS "isNextIn15"
           FROM "NetworkDeviceDiscoveryScan""#,
    )
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(saved.try_get::<String, _>("name")?, "Stores");
    assert_eq!(saved.try_get::<i32, _>("rescanIntervalInMinutes")?, 5);
    assert_eq!(saved.try_get::<Option<bool>, _>("isNextIn15")?, Some(true));
    Ok(())
}

/// A new device takes the probe that its site names while the project may use that one: its own, or
/// one that serves every project and so has none. A probe of another project reads no device of
/// this one, whatever it is marked as.
#[tokio::test]
async fn a_site_gives_its_devices_a_probe_that_the_project_may_use() -> TestResult {
    let api = or_skip!(Api::start(register_network_hooks).await?);
    let (site, probe) = (Uuid::new_v4(), api.own_probe().await?);
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId")
           VALUES ($1, 1, $2, 'Store', 'store', $3)"#,
    )
    .bind(site)
    .bind(api.project)
    .bind(probe)
    .execute(&api.pool)
    .await?;
    let (own, other) = (Some(api.project), Some(api.other_project().await?));
    for (name, project, is_marked, is_given) in [
        ("own", own, false, true),
        ("own-marked", own, true, true),
        ("global", None, true, true),
        ("other", other, false, false),
        ("other-marked", other, true, false),
    ] {
        sqlx::query(r#"UPDATE "Probe" SET "projectId" = $1, "isGlobalProbe" = $2"#)
            .bind(project)
            .bind(is_marked)
            .execute(&api.pool)
            .await?;
        let device = json!({ "name": name, "hostname": format!("{name}.lan"), "siteId": site });
        let id = id_of(&ok(api.create("network-device", device).await?));
        let given: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "probeId" FROM "NetworkDevice" WHERE "_id" = $1::uuid"#)
                .bind(id)
                .fetch_one(&api.pool)
                .await?;
        assert_eq!(given, is_given.then_some(probe), "{name}");
    }
    Ok(())
}

/// A device's own polling interval is a minute at least, on a create and on an edit. One that was
/// saved with less goes on as it did, and the rest of it can be changed.
#[tokio::test]
async fn a_device_is_saved_with_a_polling_interval_of_at_least_a_minute() -> TestResult {
    let api = or_skip!(Api::start(register_network_hooks).await?);
    let path = "network-device";
    let device = |minutes: Value| json!({ "name": "core", "hostname": "core.lan", "pollingIntervalInMinutes": minutes });
    let refusal = "Polling Interval must be at least 1 minute.";
    let refused = [json!(0), json!(-5), json!("0")].map(|minutes| (device(minutes), refusal));
    api.refuses_creates(path, &refused).await?;
    let id = id_of(&ok(api.create(path, device(json!(1))).await?));
    api.refuses_updates(path, &id, &refused).await?;
    for minutes in [json!("3"), json!(null)] {
        ok(api.update(path, &id, device(minutes)).await?);
    }

    sqlx::query(r#"UPDATE "NetworkDevice" SET "pollingIntervalInMinutes" = 0"#)
        .execute(&api.pool)
        .await?;
    let mut form = device(json!(0));
    form["name"] = json!("edge");
    ok(api.update(path, &id, form).await?);
    let name: String = sqlx::query_scalar(r#"SELECT "name" FROM "NetworkDevice""#)
        .fetch_one(&api.pool)
        .await?;
    assert_eq!(name, "edge");
    Ok(())
}

/// A polling interval above the 1-year ceiling is refused on create and update so stale-poll
/// cutoff arithmetic can never underflow PostgreSQL timestamps.
#[tokio::test]
async fn a_device_refuses_an_excessive_polling_interval() -> TestResult {
    let api = or_skip!(Api::start(register_network_hooks).await?);
    let path = "network-device";
    let device = |minutes: Value| {
        json!({
            "name": "core-max",
            "hostname": "core-max.lan",
            "pollingIntervalInMinutes": minutes,
        })
    };
    let refusal = "Polling Interval must be at most 525600 minutes.";
    let refused = [json!(525_601), json!(i32::MAX)].map(|minutes| (device(minutes), refusal));
    api.refuses_creates(path, &refused).await?;
    let id = id_of(&ok(api.create(path, device(json!(525_600))).await?));
    api.refuses_updates(path, &id, &refused).await?;
    Ok(())
}
