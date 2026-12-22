//! Moving over from UptimeRobot (#14473): a recorded account - a website
//! monitor with a keyword (whose certificate UptimeRobot also watches), a port
//! monitor, a paused API check, a heartbeat, a UDP check OneUptime cannot make,
//! and a public status page showing some of them - is answered by a local
//! server standing in for UptimeRobot's v3 API. The real adapter reads it in a
//! run, the preview says what is made and what is not and why, and the import
//! makes the monitors - checked as UptimeRobot checked them, from the
//! project's probe, the paused one paused - and the page, showing the monitors
//! that came over.

use super::*;
use ou_domain_platform::tool_import::catalog::UPTIMEROBOT_HOST;

/// The account's Read-only API key, and how UptimeRobot is sent it.
const UPTIMEROBOT_KEY: &str = "ur-app-key";
const UPTIMEROBOT_AUTHORIZATION: &str = "Bearer ur-app-key";

/// One page of a list, as UptimeRobot answers it: the next page's link names
/// the cursor, the last page has none.
fn uptime_robot_page(data: Value, cursor: Option<&str>) -> Value {
    json!({
        "data": data,
        "nextLink": cursor.map(|cursor| {
            format!("https://api.uptimerobot.com/v3/monitors?cursor={cursor}&limit=200")
        }),
    })
}

/// UptimeRobot's v3 API, as an account with five monitors (on two pages), a
/// public status page and a maintenance window answers it.
fn uptime_robot(path: &str, query: &HashMap<String, String>) -> Answer {
    match path {
        "/v3/user/me" => (
            200,
            json!({ "email": "ops@acme.com", "fullName": "Acme Ops" }),
        ),
        // The second page: from the cursor the first ended at.
        "/v3/monitors" if query.get("cursor").map(String::as_str) == Some("503") => (
            200,
            uptime_robot_page(
                json!([
                    {
                        "id": 504, "friendlyName": "Nightly backup", "type": "HEARTBEAT",
                        "interval": 86400, "gracePeriod": 3600, "status": "UP", "tags": []
                    },
                    {
                        "id": 505, "friendlyName": "Syslog", "url": "logs.example.com", "type": "UDP",
                        "port": 514, "interval": 300, "status": "UP", "tags": []
                    }
                ]),
                None,
            ),
        ),
        "/v3/monitors" => (
            200,
            uptime_robot_page(
                json!([
                    {
                        "id": 501, "friendlyName": "Storefront", "url": "https://shop.example.com/cart",
                        "type": "KEYWORD", "interval": 60, "timeout": 30, "status": "UP",
                        "httpMethodType": "GET", "keywordType": "ALERT_NOT_EXISTS",
                        "keywordValue": "Add to cart", "keywordCaseType": 0,
                        "successHttpResponseCodes": ["2xx"], "followRedirections": true,
                        "sslExpirationReminder": true, "config": { "sslExpirationPeriodDays": [7, 14] },
                        "tags": [{ "id": 7, "name": "shop" }]
                    },
                    {
                        "id": 502, "friendlyName": "Database", "url": "db.example.com", "type": "PORT",
                        "port": 5432, "portAlertCondition": "CLOSED", "interval": 300, "timeout": 10,
                        "status": "UP", "tags": []
                    },
                    {
                        "id": 503, "friendlyName": "Orders API", "url": "https://api.example.com/orders",
                        "type": "HTTP", "interval": 120, "status": "PAUSED", "httpMethodType": "POST",
                        "customHttpHeaders": {
                            "Content-Type": "application/json",
                            "Authorization": "Bearer orders-secret"
                        },
                        "postValueType": "RAW_JSON", "postValueData": { "ping": true }, "tags": []
                    }
                ]),
                Some("503"),
            ),
        ),
        "/v3/psps" => (
            200,
            uptime_robot_page(
                json!([{
                    "id": 601, "friendlyName": "Acme status", "monitorIds": [502, 501, 505], "tagIds": [],
                    "customSettings": { "features": { "showUptimePercentage": "true", "showBars": "false" } },
                    "isPasswordSet": false, "customDomain": "status.acme.com",
                    "subscription": true, "noIndex": false
                }]),
                None,
            ),
        ),
        "/v3/maintenance-windows" => (
            200,
            uptime_robot_page(json!([{ "id": 9, "friendlyName": "Patch night" }]), None),
        ),
        _ => (404, json!({ "message": "Not Found", "statusCode": 404 })),
    }
}

#[tokio::test]
async fn an_uptimerobot_account_is_read_page_by_page_and_its_monitors_and_status_page_imported(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let probe = project.add_probe().await?;

    let (transport, seen) =
        serve(UPTIMEROBOT_HOST, UPTIMEROBOT_AUTHORIZATION, uptime_robot).await?;
    let body = json!({ "source": "UptimeRobot", "apiKey": UPTIMEROBOT_KEY });
    let (run_id, preview, waits) = project
        .read_with_waits(transport.clone(), body.clone())
        .await?;

    // Every list was read 200 at a time, the monitors' second page from the
    // cursor the first ended at, one request every six seconds.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert!(
        requests
            .iter()
            .any(|uri| uri.starts_with("/v3/monitors") && uri.contains("cursor=503")),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .filter(|uri| !uri.starts_with("/v3/user/me"))
            .all(|uri| uri.contains("limit=200")),
        "{requests:?}"
    );
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(waits, vec![6000; requests.len().saturating_sub(1)]);

    // The preview: what each monitor becomes, what is not made and why.
    assert_eq!(preview["run"]["accountName"], "ops@acme.com");
    let plan = &preview["plan"];
    assert_eq!(
        plan["notes"],
        json!([{ "code": "MaintenanceWindowsNotRead", "values": { "count": 1 } }]),
        "maintenance windows are counted, not brought over"
    );
    let items = &plan["items"];
    let storefront = item(items, "Monitor:501")?;
    assert_eq!(storefront["action"], "Create");
    assert_eq!(storefront["isSelectedByDefault"], true);
    assert_eq!(
        storefront["summary"],
        json!({ "monitorType": "Website", "destination": "https://shop.example.com/cart", "intervalSeconds": 60 })
    );
    assert_eq!(storefront["notes"], json!([]));
    assert_eq!(
        item(items, "Monitor:502")?["summary"],
        json!({ "monitorType": "Port", "destination": "db.example.com", "intervalSeconds": 300 })
    );
    // Paused in UptimeRobot: offered, not ticked, its secret header named.
    let orders = item(items, "Monitor:503")?;
    assert_eq!(orders["action"], "Create");
    assert_eq!(orders["isSelectable"], true);
    assert_eq!(orders["isSelectedByDefault"], false);
    assert_eq!(orders["summary"]["monitorType"], "API");
    assert_eq!(
        orders["notes"],
        json!([
            { "code": "MonitorHeaderLeftOut", "values": { "header": "Authorization" } },
            { "code": "MonitorPaused" }
        ])
    );
    let backup = item(items, "Monitor:504")?;
    assert_eq!(backup["action"], "Create");
    assert_eq!(
        backup["summary"],
        json!({ "monitorType": "Incoming Request" })
    );
    assert_eq!(
        backup["notes"],
        json!([{ "code": "MonitorNewHeartbeatAddress" }])
    );
    // UDP: no OneUptime monitor does the same.
    let syslog = item(items, "Monitor:505")?;
    assert_eq!(syslog["action"], "Skip");
    assert_eq!(syslog["isSelectable"], false);
    assert_eq!(
        syslog["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "UDP" } })
    );
    // The certificate UptimeRobot warned about, watched by a monitor of its own.
    let certificate = item(items, "Monitor:501:certificate")?;
    assert_eq!(certificate["name"], "Storefront certificate");
    assert_eq!(
        certificate["summary"],
        json!({ "monitorType": "SSL Certificate", "destination": "https://shop.example.com/cart", "intervalSeconds": 3600 })
    );
    let page = item(items, "StatusPage:601")?;
    assert_eq!(page["action"], "Create");
    assert_eq!(page["summary"]["resourceCount"], 3);
    assert_eq!(
        page["references"],
        json!(["Monitor:502", "Monitor:501", "Monitor:505"])
    );
    assert_eq!(
        page["notes"],
        json!([{ "code": "StatusPageCustomDomain", "values": { "domain": "status.acme.com" } }])
    );

    // Everything that can be ticked - the paused check too, to come over paused.
    let keys: Vec<String> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter(|item| item["isSelectable"] == json!(true))
        .filter_map(|item| item["key"].as_str().map(ToString::to_string))
        .collect();
    assert_eq!(
        keys,
        [
            "Monitor:501",
            "Monitor:502",
            "Monitor:503",
            "Monitor:504",
            "Monitor:501:certificate",
            "StatusPage:601",
        ]
    );
    let ticked: Vec<&str> = keys.iter().map(String::as_str).collect();
    let report = project.import_keys(&run_id, &ticked, false).await?;
    for key in &ticked {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    let skipped = item(&report["items"], "Monitor:505")?;
    assert_eq!(skipped["outcome"], "Skipped");
    assert_eq!(
        skipped["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "UDP" } })
    );
    assert_eq!(
        item(&report["items"], "StatusPage:601")?["notes"],
        json!([
            { "code": "StatusPageCustomDomain", "values": { "domain": "status.acme.com" } },
            { "code": "StatusPageMonitorLeftOut", "values": { "name": "Syslog" } }
        ])
    );

    // The keyword monitor: a Website monitor of the page, up while it answers
    // a 2xx with "Add to cart" on it, checked every minute.
    let storefront = project.row("Monitor", "name", "Storefront").await?;
    assert_eq!(storefront["monitorType"], "Website");
    assert_eq!(storefront["monitoringInterval"], "* * * * *");
    assert_eq!(storefront["disableActiveMonitoring"], false);
    let step = step_of(&storefront);
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://shop.example.com/cart"
    );
    assert_eq!(step["requestType"], "GET");
    for (check_on, filter_type, value) in [
        ("Response Body", "Contains", json!("Add to cart")),
        ("Response Body", "Not Contains", json!("Add to cart")),
        (
            "Response Status Code",
            "Greater Than Or Equal To",
            json!(200),
        ),
        ("Response Status Code", "Less Than", json!(300)),
    ] {
        assert!(
            has_filter(&storefront, check_on, filter_type, &value),
            "{check_on} {filter_type} {value}: {step}"
        );
    }

    // The port monitor: the host and port, every five minutes, waiting 10 seconds.
    let database = project.row("Monitor", "name", "Database").await?;
    assert_eq!(database["monitorType"], "Port");
    assert_eq!(database["monitoringInterval"], "*/5 * * * *");
    let step = step_of(&database);
    assert_eq!(step["monitorDestination"]["value"], "db.example.com");
    assert_eq!(step["monitorDestinationPort"]["value"], 5432);
    assert_eq!(step["requestTimeoutInMs"], 10000);

    // The paused check: an API monitor that sends what UptimeRobot sent - but
    // the secret header - and comes over paused.
    let orders = project.row("Monitor", "name", "Orders API").await?;
    assert_eq!(orders["monitorType"], "API");
    assert_eq!(orders["disableActiveMonitoring"], true);
    assert_eq!(orders["monitoringInterval"], "*/2 * * * *");
    let step = step_of(&orders);
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://api.example.com/orders"
    );
    assert_eq!(step["requestType"], "POST");
    assert_eq!(
        step["requestHeaders"],
        json!({ "Content-Type": "application/json" })
    );
    assert_eq!(step["requestBody"], r#"{"ping":true}"#);

    // The heartbeat: an address of its own to be pinged at, down once no ping
    // has come for its interval and grace (25 hours).
    let backup = project.row("Monitor", "name", "Nightly backup").await?;
    assert_eq!(backup["monitorType"], "Incoming Request");
    assert!(
        backup["incomingRequestSecretKey"]
            .as_str()
            .is_some_and(|key| !key.is_empty()),
        "{backup}"
    );
    assert!(
        has_filter(
            &backup,
            "Incoming Request",
            "Not Recieved In Minutes",
            &json!(1500)
        ),
        "{}",
        step_of(&backup)
    );

    // The certificate, checked hourly, warning as far ahead as UptimeRobot's
    // last reminder.
    let certificate = project
        .row("Monitor", "name", "Storefront certificate")
        .await?;
    assert_eq!(certificate["monitorType"], "SSL Certificate");
    assert_eq!(certificate["monitoringInterval"], "0 * * * *");
    assert_eq!(
        step_of(&certificate)["monitorDestination"]["value"],
        "https://shop.example.com/cart"
    );
    assert!(
        has_filter(
            &certificate,
            "Expires In Days",
            "Less Than Or Equal To",
            &json!(14)
        ),
        "{}",
        step_of(&certificate)
    );

    // What OneUptime cannot check is not made.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1::uuid AND "name" = 'Syslog'"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0
    );

    // Checked from the project's probe, as a monitor made in the form is; a
    // heartbeat is checked by none: it waits to be pinged.
    for (name, probes) in [
        ("Storefront", 1),
        ("Database", 1),
        ("Orders API", 1),
        ("Storefront certificate", 1),
        ("Nightly backup", 0),
    ] {
        let monitor_id = project.id_of("Monitor", name).await?;
        let count = project
            .count(
                r#"SELECT COUNT(*) FROM "MonitorProbe"
                    WHERE "monitorId" = $1::uuid AND "probeId" = $2::uuid AND "deletedAt" IS NULL"#,
                &[monitor_id.as_str(), probe.as_str()],
            )
            .await?;
        assert_eq!(count, probes, "{name}");
    }

    // The page, showing the monitors it named, in its order, with its
    // uptime and without its bars; the one that did not come over is left out.
    let status_page = project.row("StatusPage", "name", "Acme status").await?;
    let page_id = status_page["_id"]
        .as_str()
        .ok_or("the page's id")?
        .to_string();
    assert_eq!(status_page["isPublicStatusPage"], true);
    assert_eq!(status_page["pageTitle"], "Acme status");
    assert_eq!(status_page["enableEmailSubscribers"], true);
    assert_eq!(status_page["enableSearchEngineIndexing"], true);
    let resources = project
        .rows_of("StatusPageResource", "statusPageId", &page_id)
        .await?;
    let shown: Vec<(Value, Value)> = resources
        .iter()
        .map(|resource| {
            (
                resource["displayName"].clone(),
                resource["monitorId"].clone(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        vec![
            (json!("Database"), database["_id"].clone()),
            (json!("Storefront"), storefront["_id"].clone()),
        ]
    );
    for resource in &resources {
        assert_eq!(resource["showCurrentStatus"], true, "{resource}");
        assert_eq!(resource["showUptimePercent"], true, "{resource}");
        assert_eq!(resource["showStatusHistoryChart"], false, "{resource}");
    }

    // Every record made is remembered, finished, against this run.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[run_id.as_str()],
            )
            .await?,
        6
    );

    // Read again, everything is there already: nothing is made twice.
    let (_, again) = project.read(transport, body).await?;
    for key in &ticked {
        assert_eq!(
            item(&again["plan"]["items"], key)?["action"],
            "AlreadyImported",
            "{key}"
        );
    }
    Ok(())
}
