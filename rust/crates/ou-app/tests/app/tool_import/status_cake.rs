//! Moving over from StatusCake (#14473): a recorded account - website tests
//! with the status codes StatusCake alerts on and the text a page must (or
//! must not) hold, one of which StatusCake also watches the certificate of, a
//! TCP test, a paused test that posts JSON, a heartbeat, an SSL test and a
//! test type OneUptime cannot make, its uptime tests on two pages - is
//! answered by a local server standing in for StatusCake's API v1. The real
//! adapter reads it in a run, the preview says what is made and what is not
//! and why, and the import makes the monitors - checked as StatusCake checked
//! them, from the project's probe, the paused one paused.

use super::*;
use ou_domain_platform::tool_import::catalog::STATUSCAKE_HOST;

/// The account's API key, and how StatusCake is sent it.
const STATUSCAKE_KEY: &str = "sc-app-key";
const STATUSCAKE_AUTHORIZATION: &str = "Bearer sc-app-key";

/// One page of a list, as StatusCake answers it.
fn status_cake_page(data: Value, page: u64, page_count: u64) -> Value {
    let total = data.as_array().map_or(0, Vec::len);
    json!({
        "data": data,
        "metadata": { "page": page, "per_page": 100, "page_count": page_count, "total_count": total },
    })
}

/// An uptime test as the list gives it: an overview.
fn overview(
    id: &str,
    name: &str,
    test_type: &str,
    website_url: &str,
    check_rate: u64,
    paused: bool,
) -> Value {
    json!({
        "id": id, "name": name, "test_type": test_type, "website_url": website_url,
        "check_rate": check_rate, "paused": paused, "status": if paused { "paused" } else { "up" },
        "contact_groups": [], "tags": [], "uptime": 100
    })
}

/// The account's uptime tests, in its order: three on the first page, two on
/// the second.
fn uptime_tests() -> [Value; 5] {
    [
        overview(
            "9001",
            "Storefront",
            "HTTP",
            "https://shop.example.com/cart",
            60,
            false,
        ),
        overview("9002", "Database", "TCP", "db.example.com", 300, false),
        overview(
            "9003",
            "Orders API",
            "HTTP",
            "https://api.example.com/orders",
            120,
            true,
        ),
        overview(
            "9004",
            "Health",
            "HTTP",
            "https://example.com/health",
            1800,
            false,
        ),
        overview(
            "9005",
            "Old push",
            "PUSH",
            "https://example.com/push",
            300,
            false,
        ),
    ]
}

/// Each uptime test's own settings, as `GET /v1/uptime/{id}` adds them to its
/// overview.
fn uptime_settings(id: &str) -> Option<Value> {
    Some(match id {
        // The codes StatusCake raises an alert on, the text the page must
        // hold, and an alert before its certificate expires.
        "9001" => json!({
            "follow_redirects": true, "timeout": 20, "find_string": "Add to cart", "do_not_find": false,
            "status_codes": ["404", "500", "502", "503", "504"], "enable_ssl_alert": true,
            "custom_header": "", "post_body": "", "post_raw": ""
        }),
        "9002" => json!({ "port": 5432, "timeout": 10, "status_codes": [] }),
        // Posts JSON, with a header that holds a secret; does not follow redirects.
        "9003" => json!({
            "post_raw": "{\"ping\": true}",
            "custom_header": "{\"X-Team\":\"shop\",\"Authorization\":\"Bearer orders-secret\"}",
            "status_codes": [], "enable_ssl_alert": false
        }),
        // Up while the page does not hold the text.
        "9004" => json!({
            "find_string": "Exception", "do_not_find": true, "status_codes": [],
            "follow_redirects": true
        }),
        "9005" => json!({}),
        _ => return None,
    })
}

/// `GET /v1/uptime/{id}`: the test's overview with its own settings over it.
fn uptime_test(id: &str) -> Option<Value> {
    let settings = uptime_settings(id)?;
    let mut test = uptime_tests()
        .into_iter()
        .find(|listed| listed["id"] == id)?;
    if let (Value::Object(fields), Value::Object(settings)) = (&mut test, settings) {
        fields.extend(settings);
    }
    Some(test)
}

/// StatusCake's API v1, as the account answers it.
fn status_cake(path: &str, query: &HashMap<String, String>) -> Answer {
    let not_found = (404, json!({ "message": "Not found", "errors": {} }));
    if let Some(id) = path.strip_prefix("/v1/uptime/") {
        return uptime_test(id).map_or(not_found, |test| (200, json!({ "data": test })));
    }
    match path {
        "/v1/uptime" => {
            let [storefront, database, orders, health, push] = uptime_tests();
            if query.get("page").map(String::as_str) == Some("2") {
                (200, status_cake_page(json!([health, push]), 2, 2))
            } else {
                (
                    200,
                    status_cake_page(json!([storefront, database, orders]), 1, 2),
                )
            }
        }
        // Written without its scheme: its certificate is read over https.
        "/v1/ssl" => (
            200,
            status_cake_page(
                json!([{
                    "id": "6001", "website_url": "www.example.com", "check_rate": 86400,
                    "alert_at": [1, 7, 30], "paused": false
                }]),
                1,
                1,
            ),
        ),
        "/v1/heartbeat" => (
            200,
            status_cake_page(
                json!([{
                    "id": "7001", "name": "Nightly backup", "period": 86400,
                    "paused": false, "status": "up"
                }]),
                1,
                1,
            ),
        ),
        "/v1/maintenance-windows" => (
            200,
            status_cake_page(json!([{ "id": "1", "name": "Patch night" }]), 1, 1),
        ),
        _ => not_found,
    }
}

#[tokio::test]
async fn a_statuscake_account_is_read_page_by_page_and_its_tests_imported_as_monitors() -> TestResult
{
    let Some(project) = project().await? else {
        return Ok(());
    };
    let probe = project.add_probe().await?;

    let (transport, seen) = serve(STATUSCAKE_HOST, STATUSCAKE_AUTHORIZATION, status_cake).await?;
    let body = json!({ "source": "StatusCake", "apiKey": STATUSCAKE_KEY });
    let (run_id, preview, waits) = project
        .read_with_waits(transport.clone(), body.clone())
        .await?;

    // Both pages of uptime tests, 100 at a time; each test's own settings on
    // their own; then the SSL tests, the heartbeats and the maintenance
    // windows - one request a second.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert_eq!(
        requests,
        vec![
            "/v1/uptime?page=1&limit=100",
            "/v1/uptime?page=2&limit=100",
            "/v1/uptime/9001",
            "/v1/uptime/9002",
            "/v1/uptime/9003",
            "/v1/uptime/9004",
            "/v1/uptime/9005",
            "/v1/ssl?page=1&limit=100",
            "/v1/heartbeat?page=1&limit=100",
            "/v1/maintenance-windows?page=1&limit=100",
        ]
    );
    assert_eq!(waits, vec![1000; requests.len().saturating_sub(1)]);

    // The preview: what each test becomes, what is not made and why.
    let plan = &preview["plan"];
    assert_eq!(
        plan["notes"],
        json!([{ "code": "MaintenanceWindowsNotRead", "values": { "count": 1 } }]),
        "maintenance windows are counted, not brought over"
    );
    let items = &plan["items"];
    let storefront = item(items, "Monitor:uptime-9001")?;
    assert_eq!(storefront["action"], "Create");
    assert_eq!(storefront["isSelectedByDefault"], true);
    assert_eq!(
        storefront["summary"],
        json!({ "monitorType": "Website", "destination": "https://shop.example.com/cart", "intervalSeconds": 60 })
    );
    assert_eq!(storefront["notes"], json!([]));
    assert_eq!(
        item(items, "Monitor:uptime-9002")?["summary"],
        json!({ "monitorType": "Port", "destination": "db.example.com", "intervalSeconds": 300 })
    );
    // Paused in StatusCake: offered, not ticked, its secret header named.
    let orders = item(items, "Monitor:uptime-9003")?;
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
    assert_eq!(
        item(items, "Monitor:uptime-9004")?["summary"],
        json!({ "monitorType": "Website", "destination": "https://example.com/health", "intervalSeconds": 1800 })
    );
    // A test type no OneUptime monitor checks.
    let push = item(items, "Monitor:uptime-9005")?;
    assert_eq!(push["action"], "Skip");
    assert_eq!(push["isSelectable"], false);
    assert_eq!(
        push["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "PUSH" } })
    );
    let backup = item(items, "Monitor:heartbeat-7001")?;
    assert_eq!(backup["action"], "Create");
    assert_eq!(
        backup["summary"],
        json!({ "monitorType": "Incoming Request" })
    );
    assert_eq!(
        backup["notes"],
        json!([{ "code": "MonitorNewHeartbeatAddress" }])
    );
    // The SSL test, read over https though written without it.
    let certificate = item(items, "Monitor:ssl-6001")?;
    assert_eq!(certificate["name"], "www.example.com certificate");
    assert_eq!(
        certificate["summary"],
        json!({ "monitorType": "SSL Certificate", "destination": "https://www.example.com", "intervalSeconds": 86400 })
    );
    // The certificate the website test alerts on, watched by a monitor of its own.
    let storefront_certificate = item(items, "Monitor:uptime-9001:certificate")?;
    assert_eq!(storefront_certificate["name"], "Storefront certificate");
    assert_eq!(
        storefront_certificate["summary"],
        json!({ "monitorType": "SSL Certificate", "destination": "https://shop.example.com/cart", "intervalSeconds": 3600 })
    );

    // Everything that can be ticked - the paused test too, to come over paused.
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
            "Monitor:uptime-9001",
            "Monitor:uptime-9002",
            "Monitor:uptime-9003",
            "Monitor:uptime-9004",
            "Monitor:heartbeat-7001",
            "Monitor:ssl-6001",
            "Monitor:uptime-9001:certificate",
        ]
    );
    let ticked: Vec<&str> = keys.iter().map(String::as_str).collect();
    let report = project.import_keys(&run_id, &ticked, false).await?;
    for key in &ticked {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    let skipped = item(&report["items"], "Monitor:uptime-9005")?;
    assert_eq!(skipped["outcome"], "Skipped");
    assert_eq!(
        skipped["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "PUSH" } })
    );

    // The website test: a Website monitor of the page, up on every code
    // StatusCake does not alert on with "Add to cart" on the page, checked
    // every minute and given 20 seconds.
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
    assert_eq!(step["requestTimeoutInMs"], 20000);
    for (check_on, filter_type, value) in [
        ("Response Body", "Contains", json!("Add to cart")),
        (
            "Response Status Code",
            "Greater Than Or Equal To",
            json!(405),
        ),
        ("Response Status Code", "Less Than", json!(500)),
        (
            "Response Status Code",
            "Greater Than Or Equal To",
            json!(505),
        ),
    ] {
        assert!(
            has_filter(&storefront, check_on, filter_type, &value),
            "{check_on} {filter_type} {value}: {step}"
        );
    }
    // 404, which StatusCake alerts on, is no code that counts as up.
    assert!(
        !has_filter(
            &storefront,
            "Response Status Code",
            "Greater Than Or Equal To",
            &json!(404)
        ),
        "{step}"
    );

    // Its certificate, checked hourly, warning as the form's default does.
    let storefront_certificate = project
        .row("Monitor", "name", "Storefront certificate")
        .await?;
    assert_eq!(storefront_certificate["monitorType"], "SSL Certificate");
    assert_eq!(storefront_certificate["monitoringInterval"], "0 * * * *");
    assert_eq!(
        step_of(&storefront_certificate)["monitorDestination"]["value"],
        "https://shop.example.com/cart"
    );
    assert!(
        has_filter(
            &storefront_certificate,
            "Expires In Days",
            "Less Than Or Equal To",
            &json!(14)
        ),
        "{}",
        step_of(&storefront_certificate)
    );

    // The TCP test: the host and port, every five minutes, waiting 10 seconds.
    let database = project.row("Monitor", "name", "Database").await?;
    assert_eq!(database["monitorType"], "Port");
    assert_eq!(database["monitoringInterval"], "*/5 * * * *");
    let step = step_of(&database);
    assert_eq!(step["monitorDestination"]["value"], "db.example.com");
    assert_eq!(step["monitorDestinationPort"]["value"], 5432);
    assert_eq!(step["requestTimeoutInMs"], 10000);

    // The paused test: an API monitor that posts what StatusCake posted - but
    // the secret header - without following redirects, and comes over paused.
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
    assert_eq!(step["requestHeaders"], json!({ "X-Team": "shop" }));
    assert_eq!(step["requestBody"], r#"{"ping":true}"#);
    assert_eq!(step["doNotFollowRedirects"], true);

    // Text the page must not hold: online while "Exception" is missing from
    // the page, offline once it is there; every half hour.
    let health = project.row("Monitor", "name", "Health").await?;
    assert_eq!(health["monitorType"], "Website");
    assert_eq!(health["monitoringInterval"], "*/30 * * * *");
    for filter_type in ["Not Contains", "Contains"] {
        assert!(
            has_filter(&health, "Response Body", filter_type, &json!("Exception")),
            "{filter_type}: {}",
            step_of(&health)
        );
    }

    // The heartbeat: an address of its own to be pinged at, down once no
    // ping has come for its period, a day.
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
            &json!(1440)
        ),
        "{}",
        step_of(&backup)
    );

    // The SSL test: checked daily, warning as far ahead as its first alert.
    let certificate = project
        .row("Monitor", "name", "www.example.com certificate")
        .await?;
    assert_eq!(certificate["monitorType"], "SSL Certificate");
    assert_eq!(certificate["monitoringInterval"], "0 0 * * *");
    assert_eq!(
        step_of(&certificate)["monitorDestination"]["value"],
        "https://www.example.com/"
    );
    assert!(
        has_filter(
            &certificate,
            "Expires In Days",
            "Less Than Or Equal To",
            &json!(30)
        ),
        "{}",
        step_of(&certificate)
    );

    // What OneUptime cannot check is not made.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1::uuid AND "name" = 'Old push'"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0
    );

    // Checked from the project's probe, as a monitor made in the form is; a
    // heartbeat is checked by none: it waits to be pinged.
    for (name, probes) in [
        ("Storefront", 1),
        ("Storefront certificate", 1),
        ("Database", 1),
        ("Orders API", 1),
        ("Health", 1),
        ("www.example.com certificate", 1),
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

    // Every record made is remembered, finished, against this run.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[run_id.as_str()],
            )
            .await?,
        7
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
