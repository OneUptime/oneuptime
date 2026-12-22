//! Moving over from Pingdom (#14473): a recorded Pingdom account - an HTTPS
//! storefront whose page must say "All good" and whose certificate Pingdom
//! watches, a docs site with nothing else said, an API check that posts JSON
//! with a secret header (paused), a TCP check of a database, a ping of a
//! gateway, a UDP check, a transaction check and two maintenance windows - is
//! answered by a local server standing in for Pingdom's API 3.1, read by the
//! real adapter, previewed and imported as the project's owner. The test
//! checks the monitors made - their type, what each step checks and sends,
//! the text its criteria look for, how often it is checked, the paused one
//! made paused, each checked from the project's probe - and what the run said
//! of the checks it left out.

use super::*;
use ou_domain_platform::tool_import::catalog::PINGDOM_HOST;

/// The token the account is read with.
const PINGDOM_TOKEN: &str = "pingdom-key";

/// The header Pingdom expects it in.
const PINGDOM_AUTHORIZATION: &str = "Bearer pingdom-key";

/// A check as `GET /api/3.1/checks` lists it.
fn listed(id: u32, name: &str, kind: &str, hostname: &str, resolution: u32, status: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "type": kind,
        "hostname": hostname,
        "resolution": resolution,
        "status": status,
        "created": 1_700_000_000,
        "lasttesttime": 1_765_000_000,
        "lastresponsetime": 212,
        "tags": [{ "name": "shop", "type": "u", "count": 2 }],
    })
}

/// The account's checks, in its order.
fn checks() -> Vec<Value> {
    vec![
        listed(2001, "Storefront", "http", "shop.example.com", 5, "up"),
        listed(2002, "Docs", "http", "docs.example.com", 1, "up"),
        listed(2003, "Orders API", "http", "api.example.com", 1, "paused"),
        listed(2004, "Database", "tcp", "db.example.com", 5, "up"),
        listed(2005, "Gateway", "ping", "10.0.0.1", 1, "up"),
        listed(2006, "Syslog", "udp", "logs.example.com", 5, "up"),
    ]
}

/// A check as `GET /api/3.1/checks/{id}` answers it: as listed, with its
/// type's own settings keyed by the type. A ping or a UDP check has none
/// beyond its host, and is never asked for.
fn check(id: u32) -> Option<Value> {
    let (kind, settings) = match id {
        2001 => (
            "http",
            json!({
                "url": "/health", "encryption": true, "port": 443,
                "shouldcontain": "All good",
                "requestheaders": { "User-Agent": "Pingdom.com_bot_version_1.4" },
                "verify_certificate": true, "ssl_down_days_before": 21,
            }),
        ),
        2002 => (
            "http",
            json!({
                "url": "/index.html", "encryption": true, "port": 443,
                "requestheaders": { "User-Agent": "Pingdom.com_bot_version_1.4" },
                "verify_certificate": true, "ssl_down_days_before": 0,
            }),
        ),
        2003 => (
            "http",
            json!({
                "url": "/orders", "encryption": true, "port": 8443,
                "postdata": "{\"ping\": true}",
                "shouldnotcontain": "error",
                "requestheaders": {
                    "User-Agent": "Pingdom.com_bot_version_1.4",
                    "X-Team": "shop",
                    "X-Api-Key": "orders-secret",
                },
                "verify_certificate": true, "ssl_down_days_before": 0,
            }),
        ),
        2004 => ("tcp", json!({ "port": 5432 })),
        _ => return None,
    };
    let mut found = checks()
        .into_iter()
        .find(|candidate| candidate["id"] == json!(id))?;
    let mut types = serde_json::Map::new();
    types.insert(kind.to_string(), settings);
    found
        .as_object_mut()?
        .insert("type".to_string(), Value::Object(types));
    Some(json!({ "check": found }))
}

fn not_found() -> Answer {
    (
        404,
        json!({ "error": { "statuscode": 404, "statusdesc": "Not Found", "errormessage": "Not found" } }),
    )
}

/// Pingdom's API 3.1, as the account answers it.
fn pingdom(path: &str, _query: &HashMap<String, String>) -> Answer {
    if let Some(id) = path.strip_prefix("/api/3.1/checks/") {
        return id
            .parse::<u32>()
            .ok()
            .and_then(check)
            .map_or_else(not_found, |found| (200, found));
    }
    match path {
        "/api/3.1/checks" => (
            200,
            json!({ "checks": checks(), "counts": { "total": 6, "limited": 6, "filtered": 6 } }),
        ),
        "/api/3.1/tms/check" => (
            200,
            json!({
                "checks": [{
                    "id": 501, "name": "Checkout flow", "active": true,
                    "type": "script", "interval": 10, "region": "us-east"
                }],
                "limit": 1000, "offset": 0
            }),
        ),
        "/api/3.1/maintenance" => (
            200,
            json!({ "maintenance": [
                { "id": 31, "description": "Patch night", "from": 1_767_225_600, "to": 1_767_232_800,
                  "recurrencetype": "week", "repeatevery": 1, "effectiveto": 1_798_761_600,
                  "checks": { "uptime": [2001, 2002], "tms": [] } },
                { "id": 32, "description": "Database upgrade", "from": 1_769_904_000, "to": 1_769_911_200,
                  "recurrencetype": "none", "repeatevery": 0, "effectiveto": 1_769_911_200,
                  "checks": { "uptime": [2004], "tms": [] } }
            ] }),
        ),
        _ => not_found(),
    }
}

#[tokio::test]
async fn a_pingdom_account_is_read_and_its_checks_become_monitors_checked_from_the_projects_probe(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let probe = project.add_probe().await?;

    let (transport, seen) = serve(PINGDOM_HOST, PINGDOM_AUTHORIZATION, pingdom).await?;
    let (run_id, preview) = project
        .read(
            transport,
            json!({ "source": "Pingdom", "apiKey": PINGDOM_TOKEN }),
        )
        .await?;

    // Every check in one answer; a check's settings only where it has any
    // beyond its host - not the ping's, nor the UDP check's.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert_eq!(
        requests,
        [
            "/api/3.1/checks?include_tags=true&showencryption=true",
            "/api/3.1/checks/2001",
            "/api/3.1/checks/2002",
            "/api/3.1/checks/2003",
            "/api/3.1/checks/2004",
            "/api/3.1/tms/check",
            "/api/3.1/maintenance",
        ]
    );
    assert_eq!(preview["run"]["source"], "Pingdom");
    let items = &preview["plan"]["items"];
    // What each check becomes, ticked unless Pingdom has it paused.
    for (key, monitor_type, destination, every) in [
        (
            "Monitor:2001",
            "Website",
            "https://shop.example.com/health",
            300,
        ),
        (
            "Monitor:2002",
            "Website",
            "https://docs.example.com/index.html",
            60,
        ),
        (
            "Monitor:2003",
            "API",
            "https://api.example.com:8443/orders",
            60,
        ),
        ("Monitor:2004", "Port", "db.example.com", 300),
        ("Monitor:2005", "Ping", "10.0.0.1", 60),
        // Down while its certificate expires within 21 days: a monitor of its own.
        (
            "Monitor:2001:certificate",
            "SSL Certificate",
            "https://shop.example.com/health",
            3600,
        ),
    ] {
        let planned = item(items, key)?;
        assert_eq!(planned["action"], "Create", "{key}");
        assert_eq!(planned["summary"]["monitorType"], monitor_type, "{key}");
        assert_eq!(planned["summary"]["destination"], destination, "{key}");
        assert_eq!(planned["summary"]["intervalSeconds"], every, "{key}");
        assert_eq!(
            planned["isSelectedByDefault"],
            key != "Monitor:2003",
            "{key}"
        );
    }
    // The secret header is named, not copied; the paused check is said to be.
    assert_eq!(
        item(items, "Monitor:2003")?["notes"],
        json!([
            { "code": "MonitorHeaderLeftOut", "values": { "header": "X-Api-Key" } },
            { "code": "MonitorPaused" },
        ])
    );
    // What OneUptime has no monitor for is named, and cannot be ticked.
    let left_out = [
        ("Monitor:2006", "UDP"),
        ("Monitor:transaction:501", "transaction"),
    ];
    for (key, kind) in left_out {
        let planned = item(items, key)?;
        assert_eq!(planned["action"], "Skip", "{key}");
        assert_eq!(planned["isSelectable"], false, "{key}");
        assert_eq!(
            planned["reason"],
            json!({ "code": "MonitorTypeNotSupported", "values": { "type": kind } }),
            "{key}"
        );
    }
    // Maintenance windows are counted, not brought over.
    assert_eq!(
        preview["plan"]["notes"],
        json!([{ "code": "MaintenanceWindowsNotRead", "values": { "count": 2 } }])
    );

    // The person ticks everything that can be ticked: the paused check too.
    let ticked: Vec<String> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter(|planned| planned["isSelectable"] == json!(true))
        .filter_map(|planned| planned["key"].as_str().map(str::to_string))
        .collect();
    assert_eq!(ticked.len(), 6, "{ticked:?}");
    let keys: Vec<&str> = ticked.iter().map(String::as_str).collect();
    let report = project.import_keys(&run_id, &keys, false).await?;
    for key in &keys {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    for (key, kind) in left_out {
        assert_eq!(outcome_of(&report, key)?, "Skipped", "{key}");
        assert_eq!(
            item(&report["items"], key)?["reason"],
            json!({ "code": "MonitorTypeNotSupported", "values": { "type": kind } }),
            "{key}"
        );
    }

    // The storefront: its page loaded as Pingdom loaded it, up only while it
    // says "All good", case and all.
    let storefront = project.row("Monitor", "name", "Storefront").await?;
    assert_eq!(storefront["monitorType"], "Website");
    assert_eq!(storefront["monitoringInterval"], "*/5 * * * *");
    assert_eq!(storefront["disableActiveMonitoring"], false);
    let step = step_of(&storefront);
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://shop.example.com/health"
    );
    assert_eq!(step["requestType"], "GET");
    assert!(
        has_filter(&storefront, "Response Body", "Contains", &json!("All good")),
        "{storefront}"
    );
    assert!(
        has_filter(
            &storefront,
            "Response Body",
            "Not Contains",
            &json!("All good")
        ),
        "{storefront}"
    );
    // Its certificate, watched by a monitor of its own that warns as many
    // days ahead as Pingdom counted the check down.
    let certificate = project
        .row("Monitor", "name", "Storefront certificate")
        .await?;
    assert_eq!(certificate["monitorType"], "SSL Certificate");
    assert_eq!(certificate["monitoringInterval"], "0 * * * *");
    assert_eq!(
        step_of(&certificate)["monitorDestination"]["value"],
        "https://shop.example.com/health"
    );
    assert!(
        has_filter(
            &certificate,
            "Expires In Days",
            "Less Than Or Equal To",
            &json!(21)
        ),
        "{certificate}"
    );
    // The docs site: every minute, with no text to look for.
    let docs = project.row("Monitor", "name", "Docs").await?;
    assert_eq!(docs["monitorType"], "Website");
    assert_eq!(docs["monitoringInterval"], "* * * * *");
    assert_eq!(
        step_of(&docs)["monitorDestination"]["value"],
        "https://docs.example.com/index.html"
    );
    assert!(
        !filters_of(&docs)
            .iter()
            .any(|filter| filter["checkOn"] == "Response Body"),
        "{docs}"
    );
    // The orders API: posted to as Pingdom posted, without the secret header,
    // and paused as it was.
    let orders = project.row("Monitor", "name", "Orders API").await?;
    assert_eq!(orders["monitorType"], "API");
    assert_eq!(orders["monitoringInterval"], "* * * * *");
    assert_eq!(orders["disableActiveMonitoring"], true);
    let step = step_of(&orders);
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://api.example.com:8443/orders"
    );
    assert_eq!(step["requestType"], "POST");
    assert_eq!(step["requestHeaders"], json!({ "X-Team": "shop" }));
    assert_eq!(step["requestBody"], r#"{"ping":true}"#);
    assert!(
        has_filter(&orders, "Response Body", "Not Contains", &json!("error")),
        "{orders}"
    );
    assert!(!orders.to_string().contains("orders-secret"));
    // The database's port, and the gateway pinged.
    let database = project.row("Monitor", "name", "Database").await?;
    assert_eq!(database["monitorType"], "Port");
    assert_eq!(database["monitoringInterval"], "*/5 * * * *");
    let step = step_of(&database);
    assert_eq!(step["monitorDestination"]["value"], "db.example.com");
    assert_eq!(step["monitorDestinationPort"]["value"], 5432);
    let gateway = project.row("Monitor", "name", "Gateway").await?;
    assert_eq!(gateway["monitorType"], "Ping");
    assert_eq!(gateway["monitoringInterval"], "* * * * *");
    assert_eq!(step_of(&gateway)["monitorDestination"]["value"], "10.0.0.1");

    // Each is checked from the project's probe, as a monitor made in the form is.
    for monitor in [
        &storefront,
        &certificate,
        &docs,
        &orders,
        &database,
        &gateway,
    ] {
        let monitor_id = monitor["_id"].as_str().ok_or("the monitor's id")?;
        let probes = project
            .count(
                r#"SELECT COUNT(*) FROM "MonitorProbe"
                    WHERE "monitorId" = $1::uuid AND "probeId" = $2::uuid AND "deletedAt" IS NULL"#,
                &[monitor_id, probe.as_str()],
            )
            .await?;
        assert_eq!(probes, 1, "{}", monitor["name"]);
    }
    // What OneUptime cannot check is not made.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor"
                    WHERE "projectId" = $1::uuid AND "name" IN ('Syslog', 'Checkout flow')"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0
    );
    // Each monitor made is remembered, whole, against this run.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[run_id.as_str()],
            )
            .await?,
        6
    );

    // Read again, every monitor is there already: nothing is made twice.
    let (transport, _) = serve(PINGDOM_HOST, PINGDOM_AUTHORIZATION, pingdom).await?;
    let (_, again) = project
        .read(
            transport,
            json!({ "source": "Pingdom", "apiKey": PINGDOM_TOKEN }),
        )
        .await?;
    for key in &keys {
        assert_eq!(
            item(&again["plan"]["items"], key)?["action"],
            "AlreadyImported",
            "{key}"
        );
    }
    Ok(())
}
