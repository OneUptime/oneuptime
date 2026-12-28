//! Moving over from Better Stack (#14473): a recorded Better Stack Uptime
//! team - web, keyword, API, ping, TCP, mail and DNS monitors (one paused,
//! one a Playwright check OneUptime has no monitor for), a heartbeat, and a
//! status page with sections, the monitors it shows, an item tracked by hand
//! and email subscribers - is answered by a local server standing in for
//! Better Stack's Uptime API v2. The real adapter reads it (the run flow, on a
//! worker), the preview says what each thing becomes and what stays in Better
//! Stack, and the import, with the person's word on subscribers, makes it in
//! a fresh database as the project's owner.
//!
//! The test checks the effect: each monitor's type, its step (what it checks,
//! the request it sends, the criteria that say it is up), how often it is
//! checked, paused where Better Stack paused it, and checked from the
//! project's probe; the status page with its groups and the parts it shows,
//! each pointing at the monitor made for it; the subscribers, confirmed and
//! following what they chose; what the run said of each item, and that a
//! second read offers nothing twice.

use super::*;

/// Better Stack's Uptime API.
const HOST: &str = "incidents.betterstack.com";

/// The team's token, as Better Stack is sent it.
const AUTHORIZATION: &str = "Bearer bs-team-token";

/// The page's item in the preview.
const PAGE_KEY: &str = "StatusPage:300301";

/// The monitors the read finds, in the order the preview lists them: each
/// item's key and name, the monitor type it becomes (none: left out), and
/// whether it starts ticked.
const MONITORS: [(&str, &str, Option<&str>, bool); 11] = [
    ("Monitor:monitor-100101", "Home page", Some("Website"), true),
    ("Monitor:monitor-100102", "Checkout", Some("Website"), true),
    // Paused in Better Stack: offered, not ticked.
    ("Monitor:monitor-100103", "Orders API", Some("API"), false),
    ("Monitor:monitor-100104", "Gateway", Some("Ping"), true),
    ("Monitor:monitor-100105", "Database", Some("Port"), true),
    ("Monitor:monitor-100106", "Mail", Some("Port"), true),
    ("Monitor:monitor-100107", "Names", Some("DNS"), true),
    // A Playwright check: OneUptime has no monitor that does the same.
    ("Monitor:monitor-100108", "Signup flow", None, false),
    // The heartbeat, after the monitors.
    (
        "Monitor:heartbeat-200201",
        "Nightly backup",
        Some("Incoming Request"),
        true,
    ),
    // The item the page tracks by hand, after the checks.
    (
        "Monitor:item-300301-500504",
        "Support desk",
        Some("Manual"),
        true,
    ),
    // The home page's certificate, which Better Stack warns of, last.
    (
        "Monitor:monitor-100101:certificate",
        "Home page certificate",
        Some("SSL Certificate"),
        true,
    ),
];

/// The check OneUptime has no monitor for.
const SIGNUP_KEY: &str = "Monitor:monitor-100108";

/// Who follows the page by email, as the preview names them.
const SUBSCRIBERS: [(&str, &str); 3] = [
    ("StatusPageSubscriber:600601", "ann@example.com"),
    ("StatusPageSubscriber:600602", "bob@example.com"),
    ("StatusPageSubscriber:600603", "carol@example.com"),
];

/// The subscriber who never confirmed their address.
const UNCONFIRMED_KEY: &str = "StatusPageSubscriber:600602";

/// A monitor as `GET /api/v2/monitors` lists it: what the team set, over what
/// Better Stack writes of every monitor.
fn monitor(id: &str, set: Value) -> Value {
    let mut attributes = json!({
        "url": null,
        "pronounceable_name": null,
        "monitor_type": "status",
        "monitor_group_id": null,
        "status": "up",
        "team_name": "Acme",
        "auth_username": "",
        "auth_password": "",
        "required_keyword": null,
        "check_frequency": 300,
        "http_method": "get",
        "request_timeout": 30,
        "request_headers": [],
        "request_body": "",
        "follow_redirects": true,
        "verify_ssl": true,
        "expected_status_codes": [],
        "ssl_expiration": null,
        "port": null,
        "paused_at": null,
        "regions": ["us", "eu", "as", "au"],
        "email": true,
        "created_at": "2025-03-01T08:00:00.000Z",
        "updated_at": "2026-11-20T16:45:00.000Z"
    });
    if let (Value::Object(attributes), Value::Object(set)) = (&mut attributes, set) {
        attributes.extend(set);
    }
    json!({
        "id": id,
        "type": "monitor",
        "attributes": attributes,
        "relationships": { "policy": { "data": null } }
    })
}

/// The first page of the team's monitors: its web checks.
fn web_monitors() -> Vec<Value> {
    vec![
        monitor(
            "100101",
            json!({
                "url": "https://example.com",
                "pronounceable_name": "Home page",
                "monitor_type": "status",
                "check_frequency": 180,
                "ssl_expiration": 14
            }),
        ),
        monitor(
            "100102",
            json!({
                "url": "https://shop.example.com",
                "pronounceable_name": "Checkout",
                "monitor_type": "keyword",
                "required_keyword": "Pay now",
                "http_method": "head",
                "check_frequency": 60,
                "follow_redirects": false
            }),
        ),
        monitor(
            "100103",
            json!({
                "url": "https://api.example.com/orders",
                "pronounceable_name": "Orders API",
                "monitor_type": "expected_status_code",
                "http_method": "post",
                "request_body": "{\"ping\": true}",
                "request_headers": [
                    { "id": "8811", "name": "X-Team", "value": "shop" },
                    { "id": "8812", "name": "Authorization", "value": "Bearer orders-secret" }
                ],
                "expected_status_codes": [200, 201, 202, 204],
                "auth_username": "api",
                "auth_password": "never-read",
                "status": "paused",
                "paused_at": "2026-09-01T00:00:00.000Z"
            }),
        ),
    ]
}

/// The second page: the other checks, their timeouts in milliseconds as
/// Better Stack counts them for ping, TCP and mail.
fn other_monitors() -> Vec<Value> {
    vec![
        monitor(
            "100104",
            json!({
                "url": "10.0.0.1",
                "pronounceable_name": "Gateway",
                "monitor_type": "ping",
                "check_frequency": 30,
                "request_timeout": 2000
            }),
        ),
        monitor(
            "100105",
            json!({
                "url": "db.example.com",
                "pronounceable_name": "Database",
                "monitor_type": "tcp",
                "port": "5432",
                "request_timeout": 5000
            }),
        ),
        monitor(
            "100106",
            json!({
                "url": "mail.example.com",
                "pronounceable_name": "Mail",
                "monitor_type": "smtp",
                "port": "25,465,587",
                "request_timeout": 10000
            }),
        ),
        // The server to ask is the url; the name to look up the request body.
        monitor(
            "100107",
            json!({
                "url": "1.1.1.1",
                "pronounceable_name": "Names",
                "monitor_type": "dns",
                "request_body": "example.com",
                "required_keyword": "93.184.216.34"
            }),
        ),
        monitor(
            "100108",
            json!({
                "url": "https://example.com/signup",
                "pronounceable_name": "Signup flow",
                "monitor_type": "playwright"
            }),
        ),
    ]
}

/// The team's heartbeat: a nightly job that pings it.
fn heartbeats() -> Vec<Value> {
    vec![json!({
        "id": "200201",
        "type": "heartbeat",
        "attributes": {
            "url": "https://uptime.betterstack.com/api/v1/heartbeat/hb-nightly-token",
            "name": "Nightly backup",
            "period": 86400,
            "grace": 3600,
            "call": false,
            "sms": false,
            "email": true,
            "push": true,
            "team_wait": null,
            "heartbeat_group_id": null,
            "team_name": "Acme",
            "paused_at": null,
            "status": "up",
            "created_at": "2025-03-01T08:00:00.000Z",
            "updated_at": "2026-11-20T16:45:00.000Z"
        }
    })]
}

/// The team's status page, as `GET /api/v2/status-pages` lists it.
fn acme() -> Value {
    json!({
        "id": "300301",
        "type": "status_page",
        "attributes": {
            "company_name": "Acme",
            "company_url": "https://www.acme.example",
            "contact_url": "mailto:support@acme.example",
            "logo_url": "https://cdn.acme.example/logo.png",
            "timezone": "UTC",
            "subdomain": "acme",
            "custom_domain": "status.acme.example",
            "custom_css": null,
            "announcement": null,
            "subscribable": true,
            "hide_from_search_engines": false,
            "password_enabled": false,
            "ip_allowlist": [],
            "history": 180,
            "aggregate_state": "operational",
            "design": "v2",
            "theme": "light",
            "layout": "vertical",
            "created_at": "2025-03-01T08:00:00.000Z",
            "updated_at": "2026-11-30T17:20:00.000Z"
        }
    })
}

/// The page's sections, out of the order it shows them in.
fn sections() -> Vec<Value> {
    vec![
        json!({
            "id": "400402",
            "type": "status_page_section",
            "attributes": { "name": "Website", "position": 1 }
        }),
        json!({
            "id": "400401",
            "type": "status_page_section",
            "attributes": { "name": "API", "position": 0 }
        }),
    ]
}

/// One thing the page shows.
fn resource(id: &str, attributes: Value) -> Value {
    json!({ "id": id, "type": "status_page_resource", "attributes": attributes })
}

/// What the page shows, out of order: monitors, the heartbeat, an item
/// tracked by hand, the Playwright check, and a webhook integration
/// OneUptime cannot show.
fn resources() -> Vec<Value> {
    vec![
        resource(
            "500502",
            json!({
                "resource_id": 100_101, "resource_type": "Monitor", "public_name": "Home page",
                "explanation": "Our website", "status_page_section_id": 400_402,
                "position": 1, "widget_type": "history", "availability": 0.9998
            }),
        ),
        resource(
            "500501",
            json!({
                "resource_id": 100_103, "resource_type": "Monitor", "public_name": "Orders",
                "explanation": "", "status_page_section_id": 400_401,
                "position": 0, "widget_type": "plain", "availability": 1.0
            }),
        ),
        resource(
            "500503",
            json!({
                "resource_id": 200_201, "resource_type": "Heartbeat", "public_name": "Backups",
                "explanation": "", "status_page_section_id": 400_402,
                "position": 2, "widget_type": "response_times", "availability": 1.0
            }),
        ),
        resource(
            "500504",
            json!({
                "resource_id": null, "resource_type": "ManuallyTrackedItem",
                "public_name": "Support desk", "explanation": "",
                "status_page_section_id": null, "position": 3, "widget_type": "plain"
            }),
        ),
        resource(
            "500505",
            json!({
                "resource_id": 100_108, "resource_type": "Monitor", "public_name": "Signup",
                "explanation": "", "status_page_section_id": 400_402,
                "position": 4, "widget_type": "history", "availability": 0.97
            }),
        ),
        resource(
            "500506",
            json!({
                "resource_id": 7001, "resource_type": "WebhookIntegration", "public_name": "Deploys",
                "explanation": "", "status_page_section_id": null,
                "position": 5, "widget_type": "plain"
            }),
        ),
    ]
}

/// One email subscriber of the page.
fn subscriber(id: &str, attributes: Value) -> Value {
    json!({ "id": id, "type": "status_page_subscriber", "attributes": attributes })
}

/// Who follows the page by email.
fn subscribers() -> Vec<Value> {
    vec![
        subscriber(
            "600601",
            json!({
                "email": "Ann@Example.com",
                "confirmed_at": "2026-02-03T10:00:00.000Z",
                "status_page_resource_ids": []
            }),
        ),
        // Never confirmed their address.
        subscriber(
            "600602",
            json!({
                "email": "bob@example.com",
                "confirmed_at": null,
                "status_page_resource_ids": []
            }),
        ),
        // Follows the home page and the backups.
        subscriber(
            "600603",
            json!({
                "email": "carol@example.com",
                "confirmed_at": "2026-02-04T11:30:00.000Z",
                "status_page_resource_ids": [500_502, 500_503]
            }),
        ),
        // Not an address: the read leaves it out.
        subscriber(
            "600604",
            json!({
                "email": "dan at example.com",
                "confirmed_at": "2026-02-05T08:00:00.000Z",
                "status_page_resource_ids": []
            }),
        ),
    ]
}

/// Page `page` of `last` of a list at `path`, as Better Stack answers it: the
/// records, and the links to the others.
fn listed(path: &str, data: Vec<Value>, page: u32, last: u32) -> Value {
    let link = |page: u32| format!("https://{HOST}{path}?page={page}");
    json!({
        "data": data,
        "pagination": {
            "first": link(1),
            "last": link(last),
            "prev": (page > 1).then(|| link(page - 1)),
            "next": (page < last).then(|| link(page + 1))
        }
    })
}

/// Better Stack's Uptime API v2, as the team answers it: the monitors over two
/// pages, every other list on one.
fn better_stack(path: &str, query: &HashMap<String, String>) -> Answer {
    let page: u32 = query
        .get("page")
        .and_then(|page| page.parse().ok())
        .unwrap_or(1);
    let whole = |data: Vec<Value>| -> Answer { (200, listed(path, data, 1, 1)) };
    match path {
        "/api/v2/monitors" if page <= 1 => (200, listed(path, web_monitors(), 1, 2)),
        "/api/v2/monitors" => (200, listed(path, other_monitors(), 2, 2)),
        "/api/v2/heartbeats" => whole(heartbeats()),
        "/api/v2/status-pages" => whole(vec![acme()]),
        "/api/v2/status-pages/300301/sections" => whole(sections()),
        "/api/v2/status-pages/300301/resources" => whole(resources()),
        "/api/v2/status-pages/300301/subscribers" => whole(subscribers()),
        _ => (404, json!({ "errors": "Resource not found" })),
    }
}

fn read_body() -> Value {
    json!({ "source": "BetterStack", "apiKey": "bs-team-token" })
}

/// Whether the `index`th criteria of a monitor row's step holds a filter
/// that checks `check_on` with `filter_type` against `value`.
fn has_filter_at(
    monitor: &Value,
    index: usize,
    check_on: &str,
    filter_type: &str,
    value: &Value,
) -> bool {
    step_of(monitor)["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][index]["value"]
        ["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|filter| is_filter(filter, check_on, filter_type, value))
}

#[tokio::test]
async fn a_better_stack_team_is_read_and_imported_with_its_monitors_heartbeat_and_status_page(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let probe_id = project.add_probe().await?;

    let (transport, seen) = serve(HOST, AUTHORIZATION, better_stack).await?;
    let (run_id, preview) = project.read(transport, read_body()).await?;

    // Asked as Node asks: every list 250 a page from the first, the monitors
    // on to the second page the first says there is, then each page's parts.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert_eq!(
        requests,
        [
            "/api/v2/monitors?per_page=250&page=1",
            "/api/v2/monitors?per_page=250&page=2",
            "/api/v2/heartbeats?per_page=250&page=1",
            "/api/v2/status-pages?per_page=250&page=1",
            "/api/v2/status-pages/300301/sections?per_page=250&page=1",
            "/api/v2/status-pages/300301/resources?per_page=250&page=1",
            "/api/v2/status-pages/300301/subscribers?per_page=250&page=1",
        ]
    );

    // ---- The preview: what is made, what is not, and why.

    // The team is named as its monitors name it.
    assert_eq!(preview["run"]["accountName"], "Acme");
    let plan = &preview["plan"];
    assert_eq!(
        plan["notes"],
        json!([]),
        "nothing said of the read as a whole"
    );
    let items = &plan["items"];
    let keys: Vec<&str> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter_map(|planned| planned["key"].as_str())
        .collect();
    // The monitors - the heartbeat, the item tracked by hand and the
    // certificate after the checks - then the page, then who follows it by
    // email: not the address that is not one.
    let expected: Vec<&str> = MONITORS
        .iter()
        .map(|(key, ..)| *key)
        .chain([PAGE_KEY])
        .chain(SUBSCRIBERS.iter().map(|(key, _)| *key))
        .collect();
    assert_eq!(keys, expected);
    for (key, name, monitor_type, is_ticked) in MONITORS {
        let planned = item(items, key)?;
        assert_eq!(planned["name"], name, "{key}");
        assert_eq!(
            planned["summary"]["monitorType"],
            json!(monitor_type),
            "{key}"
        );
        let action = if monitor_type.is_some() {
            "Create"
        } else {
            "Skip"
        };
        assert_eq!(planned["action"], action, "{key}");
        assert_eq!(planned["isSelectable"], monitor_type.is_some(), "{key}");
        assert_eq!(planned["isSelectedByDefault"], is_ticked, "{key}");
    }
    // What OneUptime cannot keep of each check is said where it is.
    let home_item = item(items, "Monitor:monitor-100101")?;
    assert_eq!(home_item["summary"]["intervalSeconds"], 120);
    assert_eq!(
        home_item["notes"],
        json!([{ "code": "MonitorIntervalChanged", "values": { "every": 180, "oneUptimeEvery": 120 } }])
    );
    assert_eq!(item(items, "Monitor:monitor-100102")?["notes"], json!([]));
    assert_eq!(
        item(items, "Monitor:monitor-100103")?["notes"],
        json!([
            { "code": "MonitorHeaderLeftOut", "values": { "header": "Authorization" } },
            { "code": "MonitorSignInLeftOut" },
            { "code": "MonitorPaused" }
        ])
    );
    assert_eq!(
        item(items, "Monitor:monitor-100104")?["notes"],
        json!([{ "code": "MonitorIntervalChanged", "values": { "every": 30, "oneUptimeEvery": 60 } }])
    );
    assert_eq!(item(items, "Monitor:monitor-100105")?["notes"], json!([]));
    assert_eq!(
        item(items, "Monitor:monitor-100106")?["notes"],
        json!([{ "code": "MonitorChecksPortOnly", "values": { "protocol": "SMTP" } }])
    );
    assert_eq!(
        item(items, "Monitor:monitor-100107")?["notes"],
        json!([{ "code": "MonitorDnsAnswersLeftOut" }])
    );
    assert_eq!(
        item(items, "Monitor:heartbeat-200201")?["notes"],
        json!([{ "code": "MonitorNewHeartbeatAddress" }])
    );
    // The Playwright check is named, and says why it is left out.
    assert_eq!(
        item(items, SIGNUP_KEY)?["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "Playwright" } })
    );
    let page = item(items, PAGE_KEY)?;
    assert_eq!(page["name"], "Acme");
    assert_eq!(page["action"], "Create");
    assert_eq!(page["isSelectedByDefault"], true);
    assert_eq!(page["summary"]["resourceCount"], 5);
    assert_eq!(page["summary"]["groupCount"], 2);
    // It shows the monitors, the heartbeat, the item and the Playwright check,
    // in its order.
    assert_eq!(
        page["references"],
        json!([
            "Monitor:monitor-100103",
            "Monitor:monitor-100101",
            "Monitor:heartbeat-200201",
            "Monitor:item-300301-500504",
            "Monitor:monitor-100108"
        ])
    );
    // What stays in Better Stack is said: the webhook integration it shows,
    // its own domain and its logo.
    let page_notes = json!([
        { "code": "StatusPageResourceNotSupported", "values": { "name": "Deploys" } },
        { "code": "StatusPageCustomDomain", "values": { "domain": "status.acme.example" } },
        { "code": "StatusPageBrandingLeftOut" }
    ]);
    assert_eq!(page["notes"], page_notes);
    for (key, email) in SUBSCRIBERS {
        let follower = item(items, key)?;
        assert_eq!(follower["name"], email, "{key}");
        // Offered, not ticked: they come over only with the person's word.
        assert_eq!(follower["isSelectedByDefault"], false, "{key}");
        assert_eq!(follower["summary"]["statusPageName"], "Acme", "{key}");
        assert_eq!(follower["references"], json!([PAGE_KEY]), "{key}");
        let action = if key == UNCONFIRMED_KEY {
            "Skip"
        } else {
            "Create"
        };
        assert_eq!(follower["action"], action, "{key}");
    }
    assert_eq!(
        item(items, UNCONFIRMED_KEY)?["reason"],
        json!({ "code": "SubscriberNotConfirmed" })
    );

    // ---- The import of all it offers, with the person's word on subscribers.

    let ticked: Vec<&str> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter(|planned| planned["isSelectable"] == true)
        .filter_map(|planned| planned["key"].as_str())
        .collect();
    let offered: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|key| *key != SIGNUP_KEY && *key != UNCONFIRMED_KEY)
        .collect();
    assert_eq!(ticked, offered);
    let refused = runs::start_import(
        &project.pool,
        &project.project_id,
        &project.owner_id,
        &run_id,
        &json!({ "selectedKeys": ticked }),
        Utc::now(),
    )
    .await
    .err()
    .ok_or("subscribers without consent are refused")?;
    assert_eq!(
        refused.to_string(),
        "Confirm that you may move the subscribers you ticked, or untick them."
    );
    let report = project.import_keys(&run_id, &ticked, true).await?;
    for key in &ticked {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    let reported = &report["items"];
    let signup = item(reported, SIGNUP_KEY)?;
    assert_eq!(signup["outcome"], "Skipped");
    assert_eq!(signup["reason"]["code"], "MonitorTypeNotSupported");
    let unconfirmed = item(reported, UNCONFIRMED_KEY)?;
    assert_eq!(unconfirmed["outcome"], "Skipped");
    assert_eq!(unconfirmed["reason"]["code"], "SubscriberNotConfirmed");
    // The page shows every monitor that came over; the Playwright check,
    // never made, is left off it, and said.
    let mut reported_page_notes = page_notes.as_array().cloned().ok_or("the page's notes")?;
    reported_page_notes
        .push(json!({ "code": "StatusPageMonitorLeftOut", "values": { "name": "Signup flow" } }));
    assert_eq!(
        item(reported, PAGE_KEY)?["notes"],
        Value::Array(reported_page_notes)
    );
    // Carol follows the parts she chose, each of which came over.
    assert_eq!(
        item(reported, "StatusPageSubscriber:600603")?["notes"],
        json!([])
    );
    assert_eq!(
        project.plan(&run_id).await?["run"]["counts"],
        json!({
            "Created": 13, "Invited": 0, "Matched": 0,
            "AlreadyImported": 0, "Skipped": 2, "Failed": 0
        })
    );

    // ---- The monitors, checked as Better Stack checked them.

    let home = project.row("Monitor", "name", "Home page").await?;
    assert_eq!(home["monitorType"], "Website");
    // Every 3 minutes in Better Stack: OneUptime's closest is every 2.
    assert_eq!(home["monitoringInterval"], "*/2 * * * *");
    assert_eq!(home["disableActiveMonitoring"], false);
    // One import, one report: no "created" message for each monitor.
    assert_eq!(home["isOwnerNotifiedOfResourceCreation"], true);
    let step = step_of(&home);
    assert_eq!(step["monitorDestination"]["value"], "https://example.com/");
    assert_eq!(step["requestType"], "GET");
    assert_eq!(step["requestTimeoutInMs"], 30_000);
    // Up on any 2xx, as a status monitor is; down on anything else.
    assert!(
        has_filter_at(
            &home,
            0,
            "Response Status Code",
            "Greater Than",
            &json!(299)
        ),
        "{home}"
    );
    assert!(
        has_filter_at(
            &home,
            1,
            "Response Status Code",
            "Greater Than Or Equal To",
            &json!(200)
        ),
        "{home}"
    );
    assert!(
        has_filter_at(&home, 1, "Response Status Code", "Less Than", &json!(300)),
        "{home}"
    );

    let checkout = project.row("Monitor", "name", "Checkout").await?;
    assert_eq!(checkout["monitorType"], "Website");
    assert_eq!(checkout["monitoringInterval"], "* * * * *");
    let step = step_of(&checkout);
    // HEAD in Better Stack, which brings no page to look in.
    assert_eq!(step["requestType"], "GET");
    assert_eq!(step["doNotFollowRedirects"], true);
    assert!(
        has_filter_at(
            &checkout,
            0,
            "Response Body",
            "Not Contains",
            &json!("Pay now")
        ),
        "{checkout}"
    );
    assert!(
        has_filter_at(&checkout, 1, "Response Body", "Contains", &json!("Pay now")),
        "{checkout}"
    );

    let orders = project.row("Monitor", "name", "Orders API").await?;
    assert_eq!(orders["monitorType"], "API");
    assert_eq!(orders["monitoringInterval"], "*/5 * * * *");
    // Paused in Better Stack: it comes over paused, to be turned on by hand.
    assert_eq!(orders["disableActiveMonitoring"], true);
    let step = step_of(&orders);
    assert_eq!(step["requestType"], "POST");
    assert_eq!(step["requestHeaders"], json!({ "X-Team": "shop" }));
    assert_eq!(step["requestBody"], "{\"ping\":true}");
    // Up on the codes it lists: 200 to 202, and 204.
    assert!(
        has_filter_at(&orders, 0, "Response Status Code", "Less Than", &json!(203)),
        "{orders}"
    );
    assert!(
        has_filter_at(
            &orders,
            1,
            "Response Status Code",
            "Greater Than Or Equal To",
            &json!(204)
        ),
        "{orders}"
    );
    // Its secrets stay in Better Stack.
    let written = orders.to_string();
    assert!(
        !written.contains("orders-secret") && !written.contains("never-read"),
        "{written}"
    );

    let gateway = project.row("Monitor", "name", "Gateway").await?;
    assert_eq!(gateway["monitorType"], "Ping");
    // Every 30 seconds in Better Stack: OneUptime checks once a minute at most.
    assert_eq!(gateway["monitoringInterval"], "* * * * *");
    assert_eq!(step_of(&gateway)["monitorDestination"]["_type"], "IP");
    assert_eq!(step_of(&gateway)["monitorDestination"]["value"], "10.0.0.1");

    let database = project.row("Monitor", "name", "Database").await?;
    assert_eq!(database["monitorType"], "Port");
    let step = step_of(&database);
    assert_eq!(step["monitorDestination"]["_type"], "Hostname");
    assert_eq!(step["monitorDestination"]["value"], "db.example.com");
    assert_eq!(step["monitorDestinationPort"]["value"], 5432);
    // 5000 in Better Stack, which counts a TCP check's timeout in milliseconds.
    assert_eq!(step["requestTimeoutInMs"], 5000);

    let mail = project.row("Monitor", "name", "Mail").await?;
    assert_eq!(mail["monitorType"], "Port");
    // The first of the ports Better Stack checks.
    assert_eq!(step_of(&mail)["monitorDestinationPort"]["value"], 25);

    let names = project.row("Monitor", "name", "Names").await?;
    assert_eq!(names["monitorType"], "DNS");
    let dns = &step_of(&names)["dnsMonitor"];
    assert_eq!(dns["queryName"], "example.com");
    assert_eq!(dns["recordType"], "A");
    assert_eq!(dns["hostname"], "1.1.1.1");

    let backup = project.row("Monitor", "name", "Nightly backup").await?;
    assert_eq!(backup["monitorType"], "Incoming Request");
    // Down once no ping came for its period and its grace: 25 hours.
    assert!(
        has_filter_at(
            &backup,
            0,
            "Incoming Request",
            "Not Recieved In Minutes",
            &json!(1500)
        ),
        "{backup}"
    );
    assert!(
        has_filter_at(
            &backup,
            1,
            "Incoming Request",
            "Recieved In Minutes",
            &json!(1500)
        ),
        "{backup}"
    );

    // Tracked by hand in Better Stack: a person sets its status.
    let desk = project.row("Monitor", "name", "Support desk").await?;
    assert_eq!(desk["monitorType"], "Manual");
    assert_eq!(desk["monitorSteps"], Value::Null);
    assert_eq!(desk["monitoringInterval"], Value::Null);

    let certificate = project
        .row("Monitor", "name", "Home page certificate")
        .await?;
    assert_eq!(certificate["monitorType"], "SSL Certificate");
    // A certificate changes rarely: checked hourly.
    assert_eq!(certificate["monitoringInterval"], "0 * * * *");
    assert_eq!(
        step_of(&certificate)["monitorDestination"]["value"],
        "https://example.com/"
    );
    // A warning 14 days before it expires, as Better Stack gave.
    assert!(
        has_filter_at(
            &certificate,
            1,
            "Expires In Days",
            "Less Than Or Equal To",
            &json!(14)
        ),
        "{certificate}"
    );

    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1::uuid AND "name" = 'Signup flow'"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0,
        "a check OneUptime has no monitor for is not made"
    );

    // Checked from the project's probe, as a monitor made in the form is; a
    // heartbeat and a manual monitor are checked by no probe.
    for (made, probes) in [
        (&home, 1),
        (&checkout, 1),
        (&orders, 1),
        (&gateway, 1),
        (&database, 1),
        (&mail, 1),
        (&names, 1),
        (&certificate, 1),
        (&backup, 0),
        (&desk, 0),
    ] {
        let monitor_id = made["_id"].as_str().ok_or("the monitor's id")?;
        let count = project
            .count(
                r#"SELECT COUNT(*) FROM "MonitorProbe"
                    WHERE "monitorId" = $1::uuid AND "probeId" = $2::uuid AND "deletedAt" IS NULL"#,
                &[monitor_id, probe_id.as_str()],
            )
            .await?;
        assert_eq!(count, probes, "{}", made["name"]);
    }

    // ---- The page, its groups and the parts it shows.

    let page_row = project.row("StatusPage", "name", "Acme").await?;
    let page_id = page_row["_id"].as_str().ok_or("the page's id")?.to_string();
    assert_eq!(page_row["pageTitle"], "Acme");
    assert_eq!(page_row["isPublicStatusPage"], true);
    // 180 days in Better Stack: the 90 a status page shows at most.
    assert_eq!(page_row["showUptimeHistoryInDays"], 90);
    assert_eq!(page_row["enableEmailSubscribers"], true);
    // Carol chose what she follows: the page lets its visitors choose.
    assert_eq!(page_row["allowSubscribersToChooseResources"], true);
    assert_eq!(page_row["enableSearchEngineIndexing"], true);
    assert_eq!(page_row["isOwnerNotifiedOfResourceCreation"], true);
    let groups = project
        .rows_of("StatusPageGroup", "statusPageId", &page_id)
        .await?;
    assert_eq!(groups.len(), 2, "{groups:?}");
    // In the page's order.
    assert_eq!(groups[0]["name"], "API");
    assert_eq!(groups[0]["order"], 1);
    assert_eq!(groups[1]["name"], "Website");
    assert_eq!(groups[1]["order"], 2);
    let resources = project
        .rows_of("StatusPageResource", "statusPageId", &page_id)
        .await?;
    assert_eq!(resources.len(), 4, "{resources:?}");
    // In the page's order, each showing the monitor made for it, in its
    // section; a plain part shows no uptime bars.
    let shown = [
        ("Orders", &orders, groups[0]["_id"].clone(), false),
        ("Home page", &home, groups[1]["_id"].clone(), true),
        ("Backups", &backup, groups[1]["_id"].clone(), true),
        ("Support desk", &desk, Value::Null, false),
    ];
    for (index, (part, (name, made, group, shows_history))) in
        resources.iter().zip(&shown).enumerate()
    {
        assert_eq!(part["displayName"], *name);
        assert_eq!(part["monitorId"], made["_id"], "{name}");
        assert_eq!(part["statusPageGroupId"], *group, "{name}");
        assert_eq!(part["order"], index + 1, "{name}");
        assert_eq!(part["showCurrentStatus"], true, "{name}");
        assert_eq!(part["showUptimePercent"], *shows_history, "{name}");
        assert_eq!(part["showStatusHistoryChart"], *shows_history, "{name}");
    }
    assert_eq!(resources[0]["displayDescription"], Value::Null);
    assert_eq!(resources[1]["displayDescription"], "Our website");

    // ---- The subscribers: confirmed, sent nothing, following what they chose.

    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "StatusPageSubscriber" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
                &[project.project_id.as_str()],
            )
            .await?,
        2,
        "only the confirmed addresses come over"
    );
    let ann = project
        .row("StatusPageSubscriber", "subscriberEmail", "ann@example.com")
        .await?;
    assert_eq!(ann["statusPageId"], json!(page_id));
    assert_eq!(ann["isSubscriptionConfirmed"], true);
    assert_eq!(ann["sendYouHaveSubscribedMessage"], false);
    assert_eq!(ann["isSubscribedToAllResources"], true);
    let carol = project
        .row(
            "StatusPageSubscriber",
            "subscriberEmail",
            "carol@example.com",
        )
        .await?;
    assert_eq!(carol["statusPageId"], json!(page_id));
    assert_eq!(carol["isSubscriptionConfirmed"], true);
    assert_eq!(carol["sendYouHaveSubscribedMessage"], false);
    assert_eq!(carol["isSubscribedToAllResources"], false);
    let mut followed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageResourceId"::text FROM "StatusPageSubscriberStatusPageResource"
            WHERE "statusPageSubscriberId" = $1::uuid"#,
    )
    .bind(carol["_id"].as_str().ok_or("carol's id")?)
    .fetch_all(&project.pool)
    .await?;
    followed.sort();
    // The home page and the backups.
    let mut chosen: Vec<String> = resources
        .iter()
        .filter(|part| part["displayName"] == "Home page" || part["displayName"] == "Backups")
        .filter_map(|part| part["_id"].as_str().map(ToString::to_string))
        .collect();
    chosen.sort();
    assert_eq!(chosen.len(), 2);
    assert_eq!(followed, chosen);

    // Each record made is remembered, whole, against this run.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[&run_id],
            )
            .await?,
        13
    );

    // ---- Read again: nothing is offered twice.

    let (transport, _) = serve(HOST, AUTHORIZATION, better_stack).await?;
    let (_, again) = project.read(transport, read_body()).await?;
    let again_items = &again["plan"]["items"];
    for (key, _, monitor_type, _) in MONITORS {
        let action = if monitor_type.is_some() {
            "AlreadyImported"
        } else {
            "Skip"
        };
        assert_eq!(item(again_items, key)?["action"], action, "{key}");
    }
    assert_eq!(item(again_items, PAGE_KEY)?["action"], "AlreadyImported");
    // The subscribers brought over are read past (Node's
    // `importedSubscriberIds`), so a page with more of them than one read
    // collects comes over one import after another; the one who never
    // confirmed is named again.
    for (key, _) in SUBSCRIBERS {
        if key == UNCONFIRMED_KEY {
            assert_eq!(
                item(again_items, key)?["reason"]["code"],
                "SubscriberNotConfirmed"
            );
        } else {
            assert!(
                item(again_items, key).is_err(),
                "{key} came over before: it is read past, not offered again"
            );
        }
    }
    Ok(())
}
