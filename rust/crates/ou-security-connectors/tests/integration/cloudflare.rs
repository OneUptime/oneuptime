//! Cloudflare: its API asked as Node's own suite asks it (`CloudflareConnector.test.ts`), over a
//! fake that answers as Cloudflare does.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::cloudflare::{
    check_blocking_write_access, CLOUDFLARE_BLOCKING_ASN_CHECK_KEY,
};
use ou_security_connectors::testing::{answer, json_of, path_of, query_of, with_header, FakeApi};
use ou_security_connectors::{
    connector, iso, BlockingSettings, CheckStatus, ConnectorCheck, ConnectorError,
    ConnectorSettings, FetchOptions, FetchPurpose, FetchResult, FetchWindow, FieldChoices,
    HttpRequest, HttpResponse, Provider, TestOptions, TestResult,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration as StdDuration;

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const TOKEN: &str = "q7Zx1Lk9-Vt3Bn5Rw8_Yp2Hs4Jd6Fg0aCeMuQiO1";
const ACCOUNT: &str = "01a7362d577a6c3019a474fd6f485823";
const OTHER_ACCOUNT: &str = "9a7806061c88ada191ed06f989cc3dac";
const SHOP: &str = "023e105f4ecef8ad9ca31a8372d0c353";
const BLOG: &str = "353c0d2738a13ac9da8fece4f501e320";
const GONE: &str = "ffffffffffffffffffffffffffffffff";

/// A zone as the fake has it.
#[derive(Clone)]
struct Zone {
    id: String,
    name: String,
    account: (&'static str, &'static str),
    plan: (&'static str, &'static str),
    status: &'static str,
    /// Whether the token reads its analytics.
    analytics: bool,
    /// Over what every plan has.
    settings: Value,
    events: Vec<Value>,
}

fn zone(id: &str, name: &str, events: Vec<Value>) -> Zone {
    Zone {
        id: id.to_string(),
        name: name.to_string(),
        account: (ACCOUNT, "Acme Corp"),
        plan: ("Pro Website", "pro"),
        status: "active",
        analytics: true,
        settings: json!({}),
        events,
    }
}

impl Zone {
    fn with(mut self, settings: Value) -> Self {
        self.settings = settings;
        self
    }
}

type Scripted = Box<dyn Fn(&str, usize) -> Option<HttpResponse> + Send + Sync>;

/// Cloudflare, with its zones and a token that reads them.
struct Cloudflare {
    zones: Vec<Zone>,
    token: Value,
    /// Whether an account owns the token, and so only the account's own page knows it.
    is_accounts: bool,
    lists_zones: bool,
    /// Answers in place of the usual one, by the operation and how often it was asked.
    scripted: Scripted,
    /// Whether a page starts over whatever it is asked to go on after.
    starts_over: bool,
}

impl Cloudflare {
    fn new(zones: Vec<Zone>) -> Self {
        Self {
            zones,
            token: json!({ "status": "active" }),
            is_accounts: false,
            lists_zones: true,
            scripted: Box::new(|_, _| None),
            starts_over: false,
        }
    }

    fn serve(self) -> Arc<FakeApi> {
        let asked: Mutex<Vec<String>> = Mutex::new(Vec::new());
        FakeApi::new(move |request, _| {
            let operation = operation_of(request);
            let before = {
                let mut asked = asked.lock();
                asked.push(operation.clone());
                asked.iter().filter(|name| **name == operation).count() - 1
            };
            Ok(self.answer(request, &operation, before))
        })
    }

    fn answer(&self, request: &HttpRequest, operation: &str, before: usize) -> HttpResponse {
        if let Some(scripted) = (self.scripted)(operation, before) {
            return scripted;
        }
        if request.header_value("Authorization") != Some(&format!("Bearer {TOKEN}")) {
            return refused(401, 1000, "Invalid API Token");
        }
        let variables = &json_of(request)["variables"];
        match operation {
            "verify user" if self.is_accounts => refused(401, 1000, "Invalid API Token"),
            "verify user" | "verify account" => answer(
                200,
                &json!({ "success": true, "errors": [], "result": self.token }),
            ),
            "zones" if !self.lists_zones => {
                refused(403, 9109, "Unauthorized to access requested resource")
            }
            "zones" => self.list(request),
            "OneUptimeFirewallEventSettings" => self.of_zones(&variables["zoneTags"], |zone| {
                let mut settings = json!({
                    "enabled": true, "maxDuration": 2_592_000, "maxNumberOfFields": 30,
                    "maxPageSize": 10_000, "notOlderThan": 2_678_400
                });
                for (key, value) in zone.settings.as_object().into_iter().flatten() {
                    settings[key] = value.clone();
                }
                json!({ "zoneTag": zone.id, "settings": { "firewallEventsAdaptive": settings } })
            }),
            "OneUptimeFirewallEventCounts" => self.of_zones(&variables["zoneTags"], |zone| {
                let count: i64 = zone
                    .events
                    .iter()
                    .filter(|row| passes(row, &variables["filter"]))
                    .filter_map(|row| row["sampleInterval"].as_i64())
                    .sum();
                let groups = if count > 0 {
                    json!([{ "count": count }])
                } else {
                    json!([])
                };
                json!({ "zoneTag": zone.id, "firewallEventsAdaptiveGroups": groups })
            }),
            "OneUptimeFirewallEvents" => self.of_zones(&json!([variables["zoneTag"]]), |zone| {
                let mut filter = variables["filter"].clone();
                if let (true, Some(filter)) = (self.starts_over, filter.as_object_mut()) {
                    filter.remove("OR");
                }
                let mut rows: Vec<&Value> = zone
                    .events
                    .iter()
                    .filter(|row| passes(row, &filter))
                    .collect();
                rows.sort_by_key(|row| {
                    let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
                    (
                        text("datetime"),
                        text("rayName"),
                        row["matchIndex"].as_i64(),
                    )
                });
                rows.truncate(variables["limit"].as_u64().unwrap_or(0) as usize);
                json!({ "firewallEventsAdaptive": rows })
            }),
            _ => refused(404, 7003, "Could not route to the requested resource"),
        }
    }

    fn list(&self, request: &HttpRequest) -> HttpResponse {
        let account = query_of(request, "account.id");
        let zones: Vec<Value> = self
            .zones
            .iter()
            .filter(|zone| {
                account
                    .as_deref()
                    .is_none_or(|account| zone.account.0 == account)
            })
            .map(|zone| {
                json!({
                    "id": zone.id, "name": zone.name, "status": zone.status,
                    "account": { "id": zone.account.0, "name": zone.account.1 },
                    "plan": { "name": zone.plan.0, "legacy_id": zone.plan.1 }
                })
            })
            .collect();
        let number = |name: &str| {
            query_of(request, name)
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(1)
        };
        let (page, size) = (number("page"), number("per_page"));
        let shown: Vec<&Value> = zones.iter().skip((page - 1) * size).take(size).collect();
        answer(
            200,
            &json!({
                "success": true, "errors": [], "result": shown,
                "result_info": { "page": page, "total_pages": zones.len().div_ceil(size).max(1) }
            }),
        )
    }

    /// What `of` says of each zone asked for; a query naming one the token may not read is
    /// refused whole.
    fn of_zones(&self, tags: &Value, of: impl Fn(&Zone) -> Value) -> HttpResponse {
        let asked: Vec<&Zone> = tags
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tag| self.zones.iter().find(|zone| tag == &json!(zone.id)))
            .collect();
        let refused: Vec<&str> = asked
            .iter()
            .filter(|zone| !zone.analytics)
            .map(|zone| zone.id.as_str())
            .collect();
        if !refused.is_empty() {
            return graphql_error(200, &format!("zones {} are not authorized", json!(refused)));
        }
        let zones: Vec<Value> = asked.into_iter().map(of).collect();
        answer(
            200,
            &json!({ "data": { "viewer": { "zones": zones } }, "errors": null }),
        )
    }
}

/// Whether a row is one a filter asks for, as Cloudflare reads its keys: all must hold.
fn passes(row: &Value, filter: &Value) -> bool {
    let time = |value: &Value| {
        value
            .as_str()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
    };
    let at = time(&row["datetime"]);
    filter
        .as_object()
        .into_iter()
        .flatten()
        .all(|(key, value)| match key.as_str() {
            "datetime_geq" => at >= time(value),
            "datetime_lt" => at < time(value),
            "datetime_gt" => at > time(value),
            "datetime" => at == time(value),
            "rayName" => row["rayName"] == *value,
            "rayName_gt" => row["rayName"].as_str() > value.as_str(),
            "matchIndex_gt" => row["matchIndex"].as_i64() > value.as_i64(),
            "OR" => value
                .as_array()
                .into_iter()
                .flatten()
                .any(|filter| passes(row, filter)),
            _ => false,
        })
}

fn refused(status: u16, code: i64, message: &str) -> HttpResponse {
    let body = json!({ "success": false, "errors": [{ "code": code, "message": message }], "result": null });
    answer(status, &body)
}

fn graphql_error(status: u16, message: &str) -> HttpResponse {
    answer(
        status,
        &json!({ "data": null, "errors": [{ "message": message, "path": ["viewer"] }] }),
    )
}

/// What a request asks for: a path's, or the name of its query.
fn operation_of(request: &HttpRequest) -> String {
    let path = path_of(request);
    match path.strip_prefix("/client/v4").unwrap_or_default() {
        "/user/tokens/verify" => "verify user".to_string(),
        "/zones" => "zones".to_string(),
        "/graphql" => {
            let query = json_of(request)["query"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let named = query.strip_prefix("query ").unwrap_or_default();
            named.split('(').next().unwrap_or_default().to_string()
        }
        path if path.ends_with("/tokens/verify") => "verify account".to_string(),
        path => path.to_string(),
    }
}

fn sent(api: &FakeApi, operation: &str) -> Vec<Value> {
    api.requests()
        .iter()
        .filter(|request| operation_of(request) == operation)
        .map(|request| json_of(request)["variables"].clone())
        .collect()
}

/// An hour, three hours ago, on a whole second.
fn window() -> FetchWindow {
    // Read once: the events a test makes and the requests it expects then name the same
    // seconds, however long the test takes. Read each time, a second that turned between the
    // two failed the test.
    static START: OnceLock<i64> = OnceLock::new();
    let start = *START.get_or_init(|| (Utc::now() - Duration::hours(3)).timestamp());
    let start = DateTime::from_timestamp(start, 0).unwrap_or_default();
    FetchWindow {
        start,
        end: start + Duration::hours(1),
    }
}

/// `seconds` into the window, as Cloudflare writes it.
fn at(seconds: i64) -> String {
    (window().start + Duration::seconds(seconds)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// A block of an SQL injection, `seconds` into the window, with `changes`.
fn event_with(seconds: i64, ray: &str, changes: Value) -> Value {
    let mut event = json!({
        "action": "block", "source": "firewallManaged", "ruleId": "6179ae15870a4bb7b2d480d4843b323c",
        "description": "SQLi - Comment", "rayName": ray, "matchIndex": 0, "datetime": at(seconds),
        "clientIP": "35.205.11.131", "clientRequestHTTPHost": "shop.example.com",
        "clientRequestHTTPMethodName": "GET", "clientRequestPath": "/products",
        "clientRequestQuery": "?id=1%27%20or%201%3D1--", "userAgent": "sqlmap/1.7.2",
        "sampleInterval": 1
    });
    for (key, value) in changes.as_object().into_iter().flatten() {
        event[key] = value.clone();
    }
    event
}

fn event(seconds: i64, ray: &str) -> Value {
    event_with(seconds, ray, json!({}))
}

/// A request a rule of the customer's own let through.
fn let_through(seconds: i64, ray: &str) -> Value {
    event_with(
        seconds,
        ray,
        json!({
            "action": "skip", "source": "firewallCustom", "clientRequestPath": "/health",
            "clientRequestQuery": "", "userAgent": "OneUptime-Probe/1.0"
        }),
    )
}

fn settings(config: Value, token: &str) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::Cloudflare,
        config: members(config),
        secrets: members(json!({ "apiToken": token })),
        alerting_only: false,
        blocking: None,
    }
}

fn of_account() -> Value {
    json!({ "accountId": ACCOUNT })
}

fn options() -> FetchOptions {
    FetchOptions {
        max_requests: 120,
        max_events: 20_000,
        request_timeout: StdDuration::from_secs(5),
        sample_limit: 5,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    }
}

async fn fetch_with(
    api: &Arc<FakeApi>,
    config: Value,
    options: FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    connector(Provider::Cloudflare, api.clone())
        .fetch_events(&settings(config, TOKEN), window(), &options)
        .await
}

async fn fetch(api: &Arc<FakeApi>) -> Result<FetchResult, ConnectorError> {
    fetch_with(api, of_account(), options()).await
}

async fn test(api: &Arc<FakeApi>, config: Value) -> Result<TestResult, ConnectorError> {
    let options = TestOptions {
        request_timeout: StdDuration::from_secs(5),
        skip_availability: false,
    };
    Ok(connector(Provider::Cloudflare, api.clone())
        .test_connection(&settings(config, TOKEN), &options)
        .await)
}

async fn choices(api: &Arc<FakeApi>) -> Result<FieldChoices, ConnectorError> {
    Ok(connector(Provider::Cloudflare, api.clone())
        .list_field_choices(&settings(json!({}), TOKEN), StdDuration::from_secs(5))
        .await?
        .unwrap_or_default())
}

fn rays(read: &FetchResult) -> Vec<&str> {
    let ray = |event: &'_ NormalizedEvent| event.attributes.get("cloudflare.ray_id").cloned();
    read.events
        .iter()
        .map(|event| match ray(event) {
            Some(_) => event.attributes["cloudflare.ray_id"]
                .as_str()
                .unwrap_or_default(),
            None => "",
        })
        .collect()
}

fn check<'a>(tested: &'a TestResult, key: &str) -> Result<&'a ConnectorCheck, String> {
    tested
        .checks
        .iter()
        .find(|check| check.key == key)
        .ok_or_else(|| format!("no {key} check among {:?}", tested.checks))
}

fn statuses(tested: &TestResult) -> Vec<(&str, CheckStatus)> {
    tested
        .checks
        .iter()
        .map(|check| (check.key.as_str(), check.status))
        .collect()
}

fn refusal_of(read: Result<FetchResult, ConnectorError>) -> Result<ConnectorError, String> {
    match read {
        Err(error) => Ok(error),
        Ok(read) => Err(format!("the read did not fail: {read:?}")),
    }
}

#[tokio::test]
async fn settings_that_cannot_work_are_refused_before_anything_is_asked() -> Outcome {
    let api = Cloudflare::new(Vec::new()).serve();
    let connector = connector(Provider::Cloudflare, api.clone());
    let many = (0..51)
        .map(|id| format!("{id:032x}"))
        .collect::<Vec<_>>()
        .join(",");
    for (token, config, says) in [
        ("", of_account(), "API token is required."),
        (
            &format!("Bearer {TOKEN}"),
            of_account(),
            "without the 'Bearer' prefix",
        ),
        (
            "c2547eb745079dac9320b638f5e225cf483cc",
            of_account(),
            "looks like a Global API Key",
        ),
        (
            "has spaces in it and is not a token at all",
            of_account(),
            "the token value alone",
        ),
        (TOKEN, json!({}), "Account is required."),
        (
            TOKEN,
            json!({ "accountId": "acme" }),
            "Cloudflare account ID",
        ),
        (
            TOKEN,
            json!({ "accountId": ACCOUNT, "zoneIds": "example.com" }),
            "Cloudflare zone IDs",
        ),
        (
            TOKEN,
            json!({ "accountId": ACCOUNT, "zoneIds": many }),
            "at most 50 zones",
        ),
    ] {
        let given = settings(config, token);
        let refused = connector.validate_settings(&given).err().ok_or(says)?;
        assert!(refused.message().contains(says), "{refused}");
        assert!(refused.message() != token && !refused.message().contains(TOKEN));
    }
    for config in [
        of_account(),
        json!({ "accountId": ACCOUNT.to_uppercase(), "zoneIds": format!(" {} , {BLOG}", SHOP.to_uppercase()) }),
    ] {
        connector.validate_settings(&settings(config, TOKEN))?;
    }
    let tested = test(&api, json!({ "accountId": "nope" })).await?;
    assert_eq!(check(&tested, "authentication")?.status, CheckStatus::Fail);
    assert!(api.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_test_says_which_zones_are_read_what_their_plans_give_and_what_there_is() -> Outcome {
    let lately = iso(Utc::now() - Duration::hours(1));
    let events = vec![
        event_with(0, "a1", json!({ "datetime": lately })),
        event_with(0, "a2", json!({ "datetime": lately, "sampleInterval": 10 })),
    ];
    let mut shop = zone(SHOP, "example.com", events);
    shop.plan = ("Free Website", "free");
    let mut blog = zone(BLOG, "shop.example.com", Vec::new());
    blog.plan = ("Business Website", "business");
    let api = Cloudflare::new(vec![shop, blog]).serve();

    let tested = test(&api, of_account()).await?;
    let keys = [
        "authentication",
        "zones",
        "read-permission",
        "plan-limits",
        "detections-available",
    ];
    assert_eq!(statuses(&tested), keys.map(|key| (key, CheckStatus::Pass)));
    assert_eq!(check(&tested, "zones")?.message, "The API token reads 2 zones (every active zone of the account): example.com and shop.example.com.");
    let plans = check(&tested, "plan-limits")?;
    assert_eq!(plans.message, "example.com (Free): firewall events for 31 days, up to 30 days a query. shop.example.com (Business): firewall events for 31 days, up to 30 days a query.");
    let plan = |name: &str, plan: &str| json!({ "zone": name, "plan": plan, "firewallEvents": true, "keepsDays": 31, "queryReachesDays": 30.0, "maxPageSize": 10000 });
    assert_eq!(
        plans.details,
        Some(
            json!({ "zones": [plan("example.com", "Free"), plan("shop.example.com", "Business")] })
        )
    );
    // A row that stands for ten requests counts as ten.
    assert_eq!(check(&tested, "detections-available")?.message, "About 11 firewall events in the last 24 hours and about 11 in the last 7 days. Cloudflare samples busy zones, so these counts are estimates.");
    // It only reads.
    for request in api.requests() {
        let is_query = json_of(&request)["query"]
            .as_str()
            .is_some_and(|query| query.starts_with("query "));
        assert!(
            request.method == "GET" || (request.method == "POST" && is_query),
            "{request:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_test_names_what_the_token_lacks_and_where_and_never_the_token() -> Outcome {
    let zones = || {
        vec![
            zone(SHOP, "example.com", Vec::new()),
            zone(BLOG, "shop.example.com", Vec::new()),
        ]
    };
    use CheckStatus::{Fail, Pass, Skip, Warn};

    let mut other = Cloudflare::new(zones());
    other.scripted = Box::new(|operation, _| {
        operation
            .starts_with("verify")
            .then(|| refused(401, 1000, "Invalid API Token"))
    });
    let tested = test(&other.serve(), of_account()).await?;
    assert_eq!(
        tested
            .checks
            .iter()
            .map(|check| check.status)
            .collect::<Vec<_>>(),
        [Fail, Skip, Skip, Skip, Skip]
    );
    let sign_in = check(&tested, "authentication")?;
    assert!(
        sign_in.message.contains("Invalid API Token (1000)"),
        "{}",
        sign_in.message
    );
    assert!(sign_in
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("not a Global API Key"));
    assert!(!format!("{tested:?}").contains(TOKEN));

    let mut unlisted = Cloudflare::new(zones());
    unlisted.lists_zones = false;
    let tested = test(&unlisted.serve(), of_account()).await?;
    assert_eq!(
        tested
            .checks
            .iter()
            .map(|check| check.status)
            .collect::<Vec<_>>(),
        [Pass, Fail, Skip, Skip, Skip]
    );
    let listed = check(&tested, "zones")?;
    assert!(listed
        .message
        .contains("Unauthorized to access requested resource (9109)"));
    assert!(listed
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("Zone > Zone > Read"));

    let mut unread = zones();
    unread[1].analytics = false;
    let tested = test(&Cloudflare::new(unread).serve(), of_account()).await?;
    assert_eq!(
        tested
            .checks
            .iter()
            .map(|check| check.status)
            .collect::<Vec<_>>(),
        [Pass, Pass, Fail, Skip, Skip]
    );
    let read = check(&tested, "read-permission")?;
    assert_eq!(read.message, "The API token cannot read the analytics of shop.example.com: it lacks Zone > Analytics > Read there.");
    assert_eq!(
        read.details,
        Some(
            json!({ "missingPermission": "Zone > Analytics > Read", "zones": ["shop.example.com"] })
        )
    );

    let mut disabled = Cloudflare::new(zones());
    disabled.token = json!({ "status": "disabled" });
    let tested = test(&disabled.serve(), of_account()).await?;
    assert_eq!(
        check(&tested, "authentication")?.message,
        "Cloudflare knows the API token, but it is disabled."
    );
    assert_eq!(check(&tested, "zones")?.status, Skip);

    let mut expiring = Cloudflare::new(zones());
    expiring.token =
        json!({ "status": "active", "expires_on": iso(Utc::now() + Duration::days(3)) });
    let tested = test(&expiring.serve(), of_account()).await?;
    let sign_in = check(&tested, "authentication")?;
    assert_eq!(sign_in.status, Warn);
    assert!(sign_in
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("Roll the token"));

    // A token the account owns is known to the account's own page alone.
    let mut owned = Cloudflare::new(zones());
    owned.is_accounts = true;
    let api = owned.serve();
    let tested = test(&api, of_account()).await?;
    assert_eq!(
        check(&tested, "authentication")?.details,
        Some(json!({ "tokenOwner": "account" }))
    );
    let asked: Vec<String> = api.requests().iter().map(path_of).collect();
    assert!(asked.contains(&format!("/client/v4/accounts/{ACCOUNT}/tokens/verify")));

    for (api, config, says) in [
        (
            Cloudflare::new(Vec::new()),
            of_account(),
            "reads no zone in this account",
        ),
        (
            Cloudflare::new(zones()),
            json!({ "accountId": ACCOUNT, "zoneIds": format!("{SHOP},{GONE}") }),
            GONE,
        ),
    ] {
        let tested = test(&api.serve(), config).await?;
        let listed = check(&tested, "zones")?;
        assert_eq!(listed.status, Fail);
        assert!(listed.message.contains(says), "{}", listed.message);
    }

    // A plan without them is a warning, and so is a week without any.
    let mut plain = zones();
    plain[1] = plain[1].clone().with(json!({ "enabled": false }));
    let tested = test(&Cloudflare::new(plain).serve(), of_account()).await?;
    let plans = check(&tested, "plan-limits")?;
    assert_eq!(plans.status, Warn);
    assert!(plans
        .message
        .contains("does not offer firewall events through its API for shop.example.com"));
    let quiet = check(&tested, "detections-available")?;
    assert_eq!(quiet.status, Warn);
    assert!(quiet
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("proxied"));
    Ok(())
}

#[tokio::test]
async fn a_zone_is_read_page_after_page_by_the_last_row_each_event_once() -> Outcome {
    let api = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![
            // Three rows of one second: the next page goes on by Ray ID, then by place.
            event(10, "r3"),
            event_with(5, "r1", json!({ "matchIndex": 1, "action": "log" })),
            event(5, "r1"),
            event(5, "r2"),
            event(20, "r4"),
        ],
    )
    .with(json!({ "maxPageSize": 2 }))])
    .serve();
    let window = window();
    let read = fetch(&api).await?;
    assert_eq!(rays(&read), ["r1", "r1", "r2", "r3", "r4"]);
    assert!(read.complete);
    assert_eq!(read.fetched_count, 5);
    assert_eq!(read.request_count, api.requests().len() as u64);
    let pages = sent(&api, "OneUptimeFirewallEvents");
    assert_eq!(pages.len(), 3);
    assert_eq!(
        pages[0]["filter"],
        json!({ "datetime_geq": iso(window.start), "datetime_lt": iso(window.end) })
    );
    assert_eq!(pages[0]["limit"], 2);
    assert_eq!(
        pages[1]["filter"]["OR"],
        json!([
            { "datetime_gt": at(5) },
            { "datetime": at(5), "rayName_gt": "r1" },
            { "datetime": at(5), "rayName": "r1", "matchIndex_gt": 1 }
        ])
    );
    let asked = api.requests();
    let query = asked
        .iter()
        .map(json_of)
        .filter_map(|body| body["query"].as_str().map(str::to_string))
        .next_back()
        .unwrap_or_default();
    assert!(
        query.contains("orderBy: [datetime_ASC, rayName_ASC, matchIndex_ASC]"),
        "{query}"
    );

    // An API that starts over is not followed round and round.
    let mut broken = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![event(1, "a1"), event(2, "a2"), event(3, "a3")],
    )
    .with(json!({ "maxPageSize": 2 }))]);
    broken.starts_over = true;
    let read = fetch(&broken.serve()).await?;
    assert_eq!(rays(&read), ["a1", "a2"]);
    assert!(!read.complete);
    assert!(read
        .warnings
        .concat()
        .contains("returned the same page of example.com's firewall events twice"));
    Ok(())
}

#[tokio::test]
async fn zones_are_read_in_turn_the_chosen_ones_or_every_active_one() -> Outcome {
    let one_a_page = json!({ "maxPageSize": 1 });
    let mut waiting = zone(GONE, "new.example.com", vec![event(1, "w1")]);
    waiting.status = "pending";
    let zones = vec![
        zone(
            SHOP,
            "example.com",
            vec![event(1, "a1"), event(2, "a2"), event(3, "a3")],
        )
        .with(one_a_page.clone()),
        zone(BLOG, "shop.example.com", vec![event(2, "b1")]).with(one_a_page),
        waiting,
    ];
    let api = Cloudflare::new(zones.clone()).serve();
    let read = fetch(&api).await?;
    let asked: Vec<String> = sent(&api, "OneUptimeFirewallEvents")
        .iter()
        .map(|page| page["zoneTag"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(asked, [SHOP, BLOG, SHOP, BLOG, SHOP, SHOP]);
    assert_eq!(rays(&read), ["a1", "b1", "a2", "a3"]);
    assert_eq!(
        read.details.map(Value::Object),
        Some(json!({
            "readsEveryZone": true, "zonesRead": ["example.com · Pro", "shop.example.com · Pro"],
            "letThroughWithoutAttack": 0, "sampledEvents": 0, "estimatedRequests": 4
        }))
    );

    let api = Cloudflare::new(zones).serve();
    let read = fetch_with(
        &api,
        json!({ "accountId": ACCOUNT, "zoneIds": BLOG }),
        options(),
    )
    .await?;
    assert_eq!(rays(&read), ["b1"]);
    Ok(())
}

#[tokio::test]
async fn what_is_kept_of_a_zones_rows_is_what_cloudflare_acted_on() -> Outcome {
    let api = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![
            event_with(1, "a1", json!({ "sampleInterval": 10 })),
            let_through(2, "m1"),
            let_through(3, "m2"),
            json!({ "datetime": at(4), "rayName": "x" }),
        ],
    )])
    .serve();
    let read = fetch(&api).await?;
    assert_eq!(rays(&read), ["a1"]);
    assert_eq!((read.fetched_count, read.rejected_count), (3, 1));
    assert_eq!(read.samples.len(), 1);
    let details = read.details.clone().unwrap_or_default();
    assert_eq!(
        (
            &details["letThroughWithoutAttack"],
            &details["sampledEvents"],
            &details["estimatedRequests"]
        ),
        (&json!(2), &json!(1), &json!(12))
    );
    let said = read
        .checks
        .iter()
        .find(|check| check.key == "let-through")
        .map(|check| check.message.as_str());
    assert_eq!(said, Some("2 requests that a skip or allow rule of yours let through carried no attack, and were left out."));
    Ok(())
}

#[tokio::test]
async fn a_zone_is_asked_for_what_its_plan_allows() -> Outcome {
    let fields = [
        "datetime",
        "rayName",
        "matchIndex",
        "action",
        "source",
        "ruleId",
        "clientIP",
        "clientRequestHTTPHost",
        "clientRequestHTTPMethodName",
        "clientRequestPath",
        "clientRequestQuery",
        "userAgent",
        "sampleInterval",
        "clientCountryName",
        "clientAsn",
        "description",
        "botScore",
    ];
    let api = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![event(60, "a1"), event(2400, "a2")],
    )
    .with(
        json!({ "maxNumberOfFields": 15, "availableFields": fields, "maxDuration": 1800 }),
    )])
    .serve();
    let window = window();
    let read = fetch(&api).await?;
    assert_eq!(rays(&read), ["a1", "a2"]);
    let half = window.start + Duration::minutes(30);
    let asked: Vec<Value> = sent(&api, "OneUptimeFirewallEvents")
        .into_iter()
        .map(|page| page["filter"].clone())
        .collect();
    assert_eq!(
        asked,
        [
            json!({ "datetime_geq": iso(window.start), "datetime_lt": iso(half) }),
            json!({ "datetime_geq": iso(half), "datetime_lt": iso(window.end) })
        ]
    );
    let queries: Vec<Value> = api.requests().iter().map(json_of).collect();
    let query = queries
        .last()
        .and_then(|body| body["query"].as_str())
        .unwrap_or_default();
    assert!(query.contains("clientAsn"), "{query}");
    assert!(
        !query.contains("description")
            && !query.contains("botScore")
            && !query.contains("wafAttackScoreClass"),
        "{query}"
    );

    // The window starts three hours ago, and this plan reaches back two and a half.
    let api = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![event(60, "old"), event(3000, "a1")],
    )
    .with(json!({ "notOlderThan": 9000 }))])
    .serve();
    let read = fetch(&api).await?;
    assert_eq!(rays(&read), ["a1"]);
    assert!(read.warnings.concat().contains("Cloudflare keeps example.com's firewall events for 3 hours; the part of the window before"), "{:?}", read.warnings);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_short_wait_is_waited_out_and_a_long_one_is_the_next_polls() -> Outcome {
    let zones = || vec![zone(SHOP, "example.com", vec![event(1, "a1")])];
    for (first, waited) in [
        (
            with_header(
                refused(
                    429,
                    971,
                    "Please wait and consider throttling your request speed",
                ),
                "Retry-After",
                "5",
            ),
            5,
        ),
        (
            graphql_error(503, "too many queries in progress, please try again later"),
            2,
        ),
    ] {
        let mut busy = Cloudflare::new(zones());
        busy.scripted = Box::new(move |operation, before| {
            (operation == "OneUptimeFirewallEvents" && before == 0).then(|| first.clone())
        });
        let api = busy.serve();
        let started = tokio::time::Instant::now();
        let read = fetch(&api).await?;
        assert_eq!(rays(&read), ["a1"]);
        assert!(read.complete);
        assert_eq!(started.elapsed().as_secs(), waited);
        assert_eq!(sent(&api, "OneUptimeFirewallEvents").len(), 2);
        assert_eq!(read.request_count, api.requests().len() as u64);
    }

    let mut limited = Cloudflare::new(zones());
    limited.scripted = Box::new(|operation, _| {
        (operation == "OneUptimeFirewallEvents")
            .then(|| with_header(refused(429, 971, "Too many requests"), "Retry-After", "300"))
    });
    let api = limited.serve();
    let started = tokio::time::Instant::now();
    let error = refusal_of(fetch(&api).await)?;
    assert!(
        error
            .message()
            .contains("Cloudflare asked to wait 300 seconds"),
        "{error}"
    );
    assert_eq!(started.elapsed().as_secs(), 0);
    assert_eq!(sent(&api, "OneUptimeFirewallEvents").len(), 1);
    assert_eq!(
        error.summary().map(|summary| summary.request_count),
        Some(api.requests().len() as u64)
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_failure_asked_about_again_says_how_often_and_one_that_stands_does_not() -> Outcome {
    for (status, code, message, times, says) in [
        (
            503,
            0,
            "Service unavailable",
            3,
            "Cloudflare zones request failed (HTTP 503): Service unavailable (0). Tried 3 times.",
        ),
        (
            400,
            1001,
            "Invalid request",
            1,
            "Cloudflare zones request failed (HTTP 400): Invalid request (1001).",
        ),
    ] {
        let mut failing = Cloudflare::new(vec![zone(SHOP, "example.com", Vec::new())]);
        failing.scripted = Box::new(move |operation, _| {
            (operation == "zones").then(|| refused(status, code, message))
        });
        let api = failing.serve();
        assert_eq!(refusal_of(fetch(&api).await)?.message(), says);
        assert_eq!(api.requests().len(), times);
    }
    let mut odd = Cloudflare::new(Vec::new());
    odd.scripted = Box::new(|operation, _| {
        (operation == "zones").then(|| {
            answer(
                200,
                &json!({ "success": true, "result": { "not": "a list" } }),
            )
        })
    });
    let error = refusal_of(fetch(&odd.serve()).await)?;
    assert!(
        error
            .message()
            .starts_with("Cloudflare zones request returned an unrecognized response"),
        "{error}"
    );
    let mut echoing = Cloudflare::new(Vec::new());
    echoing.scripted = Box::new(|_, _| {
        Some(refused(
            400,
            6003,
            &format!("Invalid request headers: {TOKEN}"),
        ))
    });
    let error = refusal_of(fetch(&echoing.serve()).await)?;
    assert!(
        error.message().contains("Invalid request headers") && !error.message().contains(TOKEN),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_stops_goes_on_from_the_oldest_place_of_the_zones_it_left() -> Outcome {
    let place = |seconds: i64| Some(window().start + Duration::seconds(seconds));
    let one_a_page = json!({ "maxPageSize": 1 });
    let zones = || {
        vec![
            zone(
                SHOP,
                "example.com",
                vec![event(10, "a1"), event(20, "a2"), event(30, "a3")],
            )
            .with(one_a_page.clone()),
            zone(
                BLOG,
                "shop.example.com",
                vec![event(15, "b1"), event(25, "b2")],
            )
            .with(one_a_page.clone()),
        ]
    };
    // The zones, their plans, then four pages.
    let read = fetch_with(
        &Cloudflare::new(zones()).serve(),
        of_account(),
        FetchOptions {
            max_requests: 6,
            ..options()
        },
    )
    .await?;
    assert_eq!(rays(&read), ["a1", "b1", "a2", "b2"]);
    assert!(!read.complete);
    assert_eq!(read.resume_after, place(20));
    assert!(read
        .warnings
        .concat()
        .contains("Stopped after 6 requests with firewall events still unread."));

    let api = Cloudflare::new(vec![zone(
        SHOP,
        "example.com",
        vec![event(10, "a1"), event(20, "a2"), event(30, "a3")],
    )])
    .serve();
    let read = fetch_with(
        &api,
        of_account(),
        FetchOptions {
            max_events: 2,
            ..options()
        },
    )
    .await?;
    assert_eq!(rays(&read), ["a1", "a2"]);
    assert_eq!((read.complete, read.resume_after), (false, place(20)));

    // GraphQL's own limit is an answer of 200 that holds an error, and a wait of five minutes.
    let mut limited = Cloudflare::new(vec![
        zone(
            SHOP,
            "example.com",
            vec![event(10, "a1"), event(20, "a2"), event(30, "a3")],
        )
        .with(json!({ "maxPageSize": 2 })),
        zone(BLOG, "shop.example.com", vec![event(5, "b1")]),
    ]);
    limited.scripted = Box::new(|operation, before| {
        (operation == "OneUptimeFirewallEvents" && before == 2).then(|| {
            graphql_error(
                200,
                "rate limiter budget depleted, try again after 5 minutes",
            )
        })
    });
    let read = fetch(&limited.serve()).await?;
    assert_eq!(rays(&read), ["a1", "a2", "b1"]);
    assert_eq!((read.complete, read.resume_after), (false, place(20)));
    assert!(
        read.warnings
            .concat()
            .contains("Cloudflare's rate limit stopped the read (it asked to wait 300 seconds)."),
        "{:?}",
        read.warnings
    );
    Ok(())
}

#[tokio::test]
async fn a_zone_that_cannot_be_read_is_named_and_the_others_are_read() -> Outcome {
    let unreadable = |id: &str, name: &str| Zone {
        analytics: false,
        ..zone(id, name, vec![event(1, "b1")])
    };
    let window = window();
    let api = Cloudflare::new(vec![
        zone(SHOP, "example.com", vec![event(1, "a1")]),
        unreadable(BLOG, "shop.example.com"),
    ])
    .serve();
    let read = fetch(&api).await?;
    assert_eq!(rays(&read), ["a1"]);
    // Less than the window, and past it: the other zones keep arriving.
    assert_eq!(
        (read.complete, read.resume_after),
        (false, Some(window.end))
    );
    let said = read.warnings.concat();
    assert!(
        said.contains(
            "cannot read the analytics of shop.example.com (it lacks Zone > Analytics > Read)"
        ) && said.contains("Import this time range"),
        "{said}"
    );
    assert_eq!(
        read.details.unwrap_or_default()["unreadableZones"],
        json!(["shop.example.com"])
    );

    let api = Cloudflare::new(vec![zone(SHOP, "example.com", vec![event(1, "a1")])]).serve();
    let chosen = json!({ "accountId": ACCOUNT, "zoneIds": format!("{SHOP},{GONE}") });
    let read = fetch_with(&api, chosen, options()).await?;
    assert_eq!(rays(&read), ["a1"]);
    assert_eq!(
        (read.complete, read.resume_after),
        (false, Some(window.end))
    );
    assert!(read.warnings.concat().contains(GONE));

    let crowd = (0..51)
        .map(|id| {
            zone(
                &format!("{id:032x}"),
                &format!("zone-{id}.example.com"),
                Vec::new(),
            )
        })
        .collect();
    for (zones, says) in [
        (
            vec![
                unreadable(SHOP, "example.com"),
                unreadable(BLOG, "shop.example.com"),
            ],
            "Zone > Analytics > Read",
        ),
        (Vec::new(), "reads no active zone in this account"),
        (crowd, "choose up to 50 zones"),
    ] {
        let error = refusal_of(fetch(&Cloudflare::new(zones).serve()).await)?;
        assert!(error.message().contains(says), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn a_form_offers_the_accounts_and_zones_the_token_reads() -> Outcome {
    let mut agency = zone(GONE, "agency.example.net", Vec::new());
    agency.account = (OTHER_ACCOUNT, "Agency");
    let mut shop = zone(SHOP, "example.com", Vec::new());
    shop.plan = ("Enterprise Website", "enterprise");
    let api = Cloudflare::new(vec![
        zone(BLOG, "shop.example.com", Vec::new()),
        shop,
        agency,
    ])
    .serve();
    assert_eq!(
        serde_json::to_value(choices(&api).await?)?,
        json!({
            "accountId": [{ "value": ACCOUNT, "label": "Acme Corp" }, { "value": OTHER_ACCOUNT, "label": "Agency" }],
            "zoneIds": [
                { "value": GONE, "label": "agency.example.net", "description": "Pro", "parentValue": OTHER_ACCOUNT },
                { "value": SHOP, "label": "example.com", "description": "Enterprise", "parentValue": ACCOUNT },
                { "value": BLOG, "label": "shop.example.com", "description": "Pro", "parentValue": ACCOUNT }
            ]
        })
    );

    let many = (0..120)
        .map(|id| {
            zone(
                &format!("{id:032x}"),
                &format!("zone-{id:03}.example.com"),
                Vec::new(),
            )
        })
        .collect();
    let api = Cloudflare::new(many).serve();
    assert_eq!(choices(&api).await?["zoneIds"].len(), 120);
    assert_eq!(api.requests().len(), 3);

    let refusing = |status: u16, code: i64| {
        let mut api = Cloudflare::new(Vec::new());
        api.scripted = Box::new(move |_, _| Some(refused(status, code, "Refused")));
        api
    };
    for (api, says) in [
        (refusing(401, 1000), "Cloudflare did not accept the API token. Check that you pasted the whole token and that it is still active."),
        (refusing(403, 9109), "The API token cannot list zones. Give it Zone > Zone > Read, then try again."),
        (Cloudflare::new(Vec::new()), "The API token reads no zone. Give it Zone > Zone > Read and Zone > Analytics > Read on the zones to import, then try again."),
    ] {
        let refused = choices(&api.serve()).await.err().ok_or(says)?;
        assert_eq!(refused.message(), says);
    }
    Ok(())
}

#[tokio::test]
async fn blocking_write_access_checks_lists_rules_and_advisory_asn_permission() -> Outcome {
    let project_id = "11111111-2222-3333-4444-555555555555";
    let api = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [{
                        "id": SHOP,
                        "name": "shop.example.com",
                        "status": "active",
                        "account": { "id": ACCOUNT, "name": "Acme" },
                        "plan": { "name": "Pro Website", "legacy_id": "pro" }
                    }],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET"
            && path
                == format!(
                "/client/v4/zones/{SHOP}/rulesets/phases/http_request_firewall_custom/entrypoint"
            )
        {
            return Ok(answer(
                404,
                &json!({
                    "success": false,
                    "errors": [{ "code": 10003, "message": "could not find entrypoint" }]
                }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(
                400,
                &json!({
                    "success": false,
                    "errors": [{ "code": 10001, "message": "name must not be empty" }]
                }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/zones/{SHOP}/rulesets") {
            return Ok(answer(
                400,
                &json!({
                    "success": false,
                    "errors": [{ "code": 20001, "message": "expression is empty" }]
                }),
            ));
        }
        if method == "POST"
            && path == format!("/client/v4/accounts/{ACCOUNT}/firewall/access_rules/rules")
        {
            // Lacks optional ASN Access Rules permission -> advisory warn, still ready!
            return Ok(answer(
                403,
                &json!({
                    "success": false,
                    "errors": [{ "code": 10000, "message": "Authentication error" }]
                }),
            ));
        }
        if method == "GET" && path == "/client/v4/user/tokens/verify" {
            return Ok(answer(
                200,
                &json!({ "success": true, "result": { "id": "tok", "status": "active" } }),
            ));
        }
        if method == "POST" && path == "/client/v4/graphql" {
            return Ok(answer(
                200,
                &json!({
                    "data": {
                        "viewer": {
                            "zones": [{
                                "zoneTag": SHOP,
                                "settings": {
                                    "firewallEventsAdaptive": {
                                        "enabled": true,
                                        "maxDuration": 2592000,
                                        "maxPageSize": 10000,
                                        "notOlderThan": 2678400,
                                        "maxNumberOfFields": 30
                                    }
                                },
                                "firewallEventsAdaptiveGroups": [{ "sum": { "sampleInterval": 3 } }]
                            }]
                        }
                    }
                }),
            ));
        }
        Ok(answer(
            404,
            &json!({ "error": format!("unexpected {method} {path}") }),
        ))
    });

    let mut cfg = settings(of_account(), TOKEN);
    let checked = check_blocking_write_access(
        &cfg,
        project_id,
        &[],
        api.clone(),
        StdDuration::from_secs(5),
    )
    .await?;
    assert!(checked.is_ready, "{:?}", checked.checks);
    let pairs: Vec<(&str, CheckStatus)> = checked
        .checks
        .iter()
        .map(|c| (c.key.as_str(), c.status))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("blocking-setup", CheckStatus::Pass),
            ("blocking-lists", CheckStatus::Pass),
            ("blocking-rules", CheckStatus::Pass),
            (CLOUDFLARE_BLOCKING_ASN_CHECK_KEY, CheckStatus::Warn),
        ]
    );

    // Test Connection also runs the live blocking checks when blocking is enabled.
    cfg.blocking = Some(BlockingSettings {
        project_id: project_id.to_owned(),
        zone_ids: vec![],
    });
    let tested = connector(Provider::Cloudflare, api.clone())
        .test_connection(
            &cfg,
            &TestOptions {
                request_timeout: StdDuration::from_secs(5),
                skip_availability: true,
            },
        )
        .await;
    assert_eq!(check(&tested, "blocking-setup")?.status, CheckStatus::Pass);
    assert_eq!(check(&tested, "blocking-lists")?.status, CheckStatus::Pass);
    assert_eq!(check(&tested, "blocking-rules")?.status, CheckStatus::Pass);
    assert_eq!(
        check(&tested, CLOUDFLARE_BLOCKING_ASN_CHECK_KEY)?.status,
        CheckStatus::Warn
    );
    Ok(())
}

#[tokio::test]
async fn blocking_write_access_covers_foreign_lists_plan_limits_and_probe_outcomes() -> Outcome {
    let project_id = "11111111-2222-3333-4444-555555555555";
    let missing_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let missing_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    // Scenario 1: Free plan + owned block list + foreign challenge list + custom list + existing ruleset
    // + missing block zone (1 missing -> singular wording) + AccessRules probe Granted + lists probe Missing + rules probe Missing/Unknown
    let api1 = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        {
                            "id": SHOP,
                            "name": "free.example.com",
                            "status": "active",
                            "account": { "id": ACCOUNT, "name": "Acme" },
                            "plan": { "name": "Free Website", "legacy_id": "free" }
                        },
                        {
                            "id": BLOG,
                            "name": "blog.example.com",
                            "status": "active",
                            "account": { "id": ACCOUNT, "name": "Acme" },
                            "plan": { "name": "Free Website", "legacy_id": "free" }
                        }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        { "id": "", "name": "ignored_empty" },
                        { "id": "cust-1", "name": "customer_allow", "description": "mine", "num_items": 3 },
                        { "id": "ou-blk", "name": "oneuptime_block", "description": format!("Managed by OneUptime project {project_id}"), "num_items": 2 },
                        { "id": "for-ch", "name": "oneuptime_challenge", "description": "Managed by OneUptime project 99999999-9999-9999-9999-999999999999", "num_items": 1 }
                    ]
                }),
            ));
        }
        if method == "GET"
            && path.contains("/rulesets/phases/http_request_firewall_custom/entrypoint")
        {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": {
                        "id": "rs-1",
                        "rules": [
                            { "id": "r1", "ref": "oneuptime_blocklist_block", "action": "block", "expression": "ip.src in $oneuptime_block", "enabled": true },
                            { "id": "r2", "ref": "other_rule", "action": "challenge", "expression": "true", "enabled": false }
                        ]
                    }
                }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(
                403,
                &json!({ "success": false, "errors": [{ "code": 10000, "message": "Forbidden" }] }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/zones/{SHOP}/rulesets/rs-1/rules") {
            return Ok(answer(
                403,
                &json!({ "success": false, "errors": [{ "code": 10000, "message": "Forbidden" }] }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/zones/{BLOG}/rulesets/rs-1/rules") {
            return Ok(answer(
                403,
                &json!({ "success": false, "errors": [{ "code": 10000, "message": "Forbidden" }] }),
            ));
        }
        if method == "POST"
            && path == format!("/client/v4/accounts/{ACCOUNT}/firewall/access_rules/rules")
        {
            return Ok(answer(200, &json!({ "success": true, "result": {} })));
        }
        Ok(answer(404, &json!({ "success": false })))
    });

    let cfg = settings(
        json!({ "accountId": ACCOUNT, "zoneIds": format!("{SHOP},{BLOG}") }),
        TOKEN,
    );
    let r1 = check_blocking_write_access(
        &cfg,
        project_id,
        &[SHOP.to_owned(), BLOG.to_owned(), missing_a.to_owned()],
        api1,
        StdDuration::from_secs(5),
    )
    .await?;
    assert!(!r1.is_ready);
    let setup = r1.checks.iter().find(|c| c.key == "blocking-setup");
    assert!(setup.is_some_and(|c| {
        c.status == CheckStatus::Fail
            && c.message.contains("oneuptime_challenge already exists")
            && c.message.contains("one of the zones")
            && c.message.contains("IP Access Rules")
            && c.message.contains("Free plan")
    }));
    let lists_chk = r1.checks.iter().find(|c| c.key == "blocking-lists");
    assert!(lists_chk.is_some_and(|c| c.status == CheckStatus::Fail));
    let rules_chk = r1.checks.iter().find(|c| c.key == "blocking-rules");
    assert!(rules_chk.is_some_and(|c| {
        c.status == CheckStatus::Fail
            && c.remediation
                .as_deref()
                .unwrap_or("")
                .contains("these zones")
    }));
    let access_chk = r1.checks.iter().find(|c| c.key == "blocking-access-rules");
    assert!(access_chk.is_some_and(|c| c.status == CheckStatus::Pass));

    // Scenario 2: Enterprise & Business zones where custom rules are full (NoRuleLeft),
    // plural missing zones, and 500 server errors on probes (Warn paths + ASN Granted/Err).
    let api2 = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        {
                            "id": SHOP,
                            "name": "biz.example.com",
                            "status": "active",
                            "account": { "id": ACCOUNT, "name": "Acme" },
                            "plan": { "name": "Free Website", "legacy_id": "free" }
                        },
                        {
                            "id": BLOG,
                            "name": "ent.example.com",
                            "status": "active",
                            "account": { "id": ACCOUNT, "name": "Acme" },
                            "plan": { "name": "Enterprise Website", "legacy_id": "enterprise" }
                        },
                        {
                            "id": GONE,
                            "name": "business.example.com",
                            "status": "active",
                            "account": { "id": ACCOUNT, "name": "Acme" },
                            "plan": { "name": "Business Website", "legacy_id": "business" }
                        }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET"
            && path.contains("/rulesets/phases/http_request_firewall_custom/entrypoint")
        {
            if path.contains(SHOP) {
                // 5 rules already used on Free plan -> 0 custom rules left -> NoRuleLeft -> AccessRules!
                return Ok(answer(
                    200,
                    &json!({
                        "success": true,
                        "result": {
                            "id": "rs-full",
                            "rules": [
                                { "id": "1", "ref": "r1", "action": "block", "expression": "a" },
                                { "id": "2", "ref": "r2", "action": "block", "expression": "b" },
                                { "id": "3", "ref": "r3", "action": "block", "expression": "c" },
                                { "id": "4", "ref": "r4", "action": "block", "expression": "d" },
                                { "id": "5", "ref": "r5", "action": "block", "expression": "e" }
                            ]
                        }
                    }),
                ));
            }
            return Ok(answer(
                200,
                &json!({ "success": true, "result": { "id": "rs-ok", "rules": [] } }),
            ));
        }
        // Return 500 to exercise Warn branches on probes
        Ok(answer(
            500,
            &json!({ "success": false, "errors": [{ "code": 500, "message": "internal" }] }),
        ))
    });

    let cfg2 = settings(of_account(), TOKEN);
    let r2 = check_blocking_write_access(
        &cfg2,
        project_id,
        &[
            SHOP.to_owned(),
            BLOG.to_owned(),
            GONE.to_owned(),
            missing_a.to_owned(),
            missing_b.to_owned(),
        ],
        api2,
        StdDuration::from_secs(5),
    )
    .await?;
    assert!(!r2.is_ready);
    let setup2 = r2.checks.iter().find(|c| c.key == "blocking-setup");
    assert!(setup2.is_some_and(|c| {
        c.message.contains("2 of the zones") && c.message.contains("uses 5 of its 5 custom rules")
    }));
    let acc2 = r2.checks.iter().find(|c| c.key == "blocking-access-rules");
    assert!(acc2.is_some_and(|c| c.status == CheckStatus::Warn));

    // Scenario 3: Both actions use Lists across 2 zones, rules probe returns 500 (Warn) & ASN returns 200 (Pass),
    // plus another run where rules probe returns 403 on 1 zone (singular "this zone") & ASN returns 500 (Warn).
    let api3 = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        { "id": SHOP, "name": "a.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Business", "legacy_id": "business" } },
                        { "id": BLOG, "name": "b.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Business", "legacy_id": "business" } }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET" && path.contains("/entrypoint") {
            return Ok(answer(
                200,
                &json!({ "success": true, "result": { "id": "rs-biz", "rules": [] } }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(500, &json!({ "success": false })));
        }
        if method == "POST" && path.contains("/rulesets/") {
            return Ok(answer(500, &json!({ "success": false })));
        }
        if method == "POST" && path.contains("/access_rules/rules") {
            return Ok(answer(200, &json!({ "success": true, "result": {} })));
        }
        Ok(answer(404, &json!({ "success": false })))
    });
    let r3 = check_blocking_write_access(&cfg2, project_id, &[], api3, StdDuration::from_secs(5))
        .await?;
    assert!(r3
        .checks
        .iter()
        .any(|c| c.key == "blocking-lists" && c.status == CheckStatus::Warn));
    assert!(r3
        .checks
        .iter()
        .any(|c| c.key == "blocking-rules" && c.status == CheckStatus::Warn));
    assert!(r3
        .checks
        .iter()
        .any(|c| c.key == CLOUDFLARE_BLOCKING_ASN_CHECK_KEY && c.status == CheckStatus::Pass));

    let api4 = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        { "id": SHOP, "name": "a.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } },
                        { "id": BLOG, "name": "b.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET" && path.contains("/entrypoint") {
            return Ok(answer(
                200,
                &json!({ "success": true, "result": { "id": "rs-pro", "rules": [] } }),
            ));
        }
        if method == "POST" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": {} })));
        }
        if method == "POST" && path.contains(SHOP) {
            return Ok(answer(
                403,
                &json!({ "success": false, "errors": [{ "code": 10000, "message": "Forbidden" }] }),
            ));
        }
        if method == "POST" && path.contains(BLOG) {
            return Ok(answer(200, &json!({ "success": true, "result": {} })));
        }
        if method == "POST" && path.contains("/access_rules/rules") {
            return Ok(answer(500, &json!({ "success": false })));
        }
        Ok(answer(404, &json!({ "success": false })))
    });
    let r4 = check_blocking_write_access(&cfg2, project_id, &[], api4, StdDuration::from_secs(5))
        .await?;
    assert!(r4.checks.iter().any(|c| {
        c.key == "blocking-rules"
            && c.status == CheckStatus::Fail
            && c.remediation.as_deref().unwrap_or("").contains("this zone")
    }));
    assert!(r4
        .checks
        .iter()
        .any(|c| c.key == CLOUDFLARE_BLOCKING_ASN_CHECK_KEY && c.status == CheckStatus::Warn));

    // Scenario 4: All zones pass custom rules probe -> "all 2 zones" wording
    let api5 = FakeApi::new(move |request, _| {
        let path = path_of(request);
        let method = request.method.as_str();
        if method == "GET" && path == "/client/v4/zones" {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [
                        { "id": SHOP, "name": "a.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } },
                        { "id": BLOG, "name": "b.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } }
                    ],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET" && path.contains("/entrypoint") {
            return Ok(answer(
                200,
                &json!({ "success": true, "result": { "id": "rs-pro", "rules": [] } }),
            ));
        }
        Ok(answer(200, &json!({ "success": true, "result": {} })))
    });
    let r5 = check_blocking_write_access(&cfg2, project_id, &[], api5, StdDuration::from_secs(5))
        .await?;
    assert!(r5.is_ready);
    assert!(r5
        .checks
        .iter()
        .any(|c| c.key == "blocking-rules" && c.message.contains("all 2 zones")));
    Ok(())
}

#[tokio::test]
async fn blocking_write_access_handles_read_account_failures_and_unrecognized_payloads() -> Outcome
{
    let project_id = "11111111-2222-3333-4444-555555555555";
    let cfg = settings(of_account(), TOKEN);

    // 1. Zones 403 -> permission remediation; Zones 500 -> retry remediation
    for (status, expected_remed) in [
        (403u16, "Account > Account Filter Lists > Edit"),
        (500u16, "Test again in a few minutes."),
    ] {
        let api = FakeApi::new(move |_, _| {
            Ok(answer(
                status,
                &json!({ "success": false, "errors": [{ "code": 9109, "message": "Denied" }] }),
            ))
        });
        let res =
            check_blocking_write_access(&cfg, project_id, &[], api, StdDuration::from_secs(5))
                .await?;
        assert!(!res.is_ready);
        assert!(res.checks[0]
            .remediation
            .as_deref()
            .unwrap_or("")
            .contains(expected_remed));
    }

    // 2. Lists 403, Lists 500, Lists malformed (non-array result)
    for list_resp in [
        answer(
            403,
            &json!({ "success": false, "errors": [{ "code": 10000, "message": "Denied" }] }),
        ),
        answer(
            500,
            &json!({ "success": false, "errors": [{ "code": 500, "message": "Err" }] }),
        ),
        answer(200, &json!({ "success": true, "result": "not-an-array" })),
    ] {
        let api = FakeApi::new(move |request, _| {
            let path = path_of(request);
            if path == "/client/v4/zones" {
                return Ok(answer(
                    200,
                    &json!({
                        "success": true,
                        "result": [{ "id": SHOP, "name": "a.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } }],
                        "result_info": { "page": 1, "total_pages": 1 }
                    }),
                ));
            }
            Ok(list_resp.clone())
        });
        let res =
            check_blocking_write_access(&cfg, project_id, &[], api, StdDuration::from_secs(5))
                .await?;
        assert!(!res.is_ready);
    }

    // 3. Entrypoint 403, Entrypoint 500, Entrypoint non-object result, Entrypoint empty id
    for ep_resp in [
        answer(
            403,
            &json!({ "success": false, "errors": [{ "code": 10000, "message": "Denied" }] }),
        ),
        answer(
            500,
            &json!({ "success": false, "errors": [{ "code": 500, "message": "Err" }] }),
        ),
        answer(200, &json!({ "success": true, "result": "bad" })),
        answer(200, &json!({ "success": true, "result": { "id": "" } })),
    ] {
        let api = FakeApi::new(move |request, _| {
            let path = path_of(request);
            if path == "/client/v4/zones" {
                return Ok(answer(
                    200,
                    &json!({
                        "success": true,
                        "result": [{ "id": SHOP, "name": "a.example.com", "status": "active", "account": { "id": ACCOUNT, "name": "Acme" }, "plan": { "name": "Pro", "legacy_id": "pro" } }],
                        "result_info": { "page": 1, "total_pages": 1 }
                    }),
                ));
            }
            if path == format!("/client/v4/accounts/{ACCOUNT}/rules/lists") {
                return Ok(answer(200, &json!({ "success": true, "result": [] })));
            }
            Ok(ep_resp.clone())
        });
        let res =
            check_blocking_write_access(&cfg, project_id, &[], api, StdDuration::from_secs(5))
                .await?;
        assert!(!res.is_ready);
    }
    Ok(())
}
