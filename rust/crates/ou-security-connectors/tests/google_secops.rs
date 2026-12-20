//! Google SecOps against a fake of its Chronicle API and of Google's token endpoint, held to
//! Node's suites (`GoogleSecOpsConnector*.test.ts`, `GoogleSecOpsAuth.test.ts`,
//! `GoogleSecOpsRequestContract.test.ts`, `GoogleSecOpsResponseParsing.test.ts`,
//! `GoogleSecOpsErrorHandling.test.ts`, `GoogleSecOpsSearchDetections.test.ts`,
//! `GoogleSecOpsCuratedRuleCounts.test.ts`): the requests Google is sent, and what the connection
//! makes of its answers.

mod google_account;

use chrono::{DateTime, Duration, Utc};
use google_account::{ServiceAccount, ACCOUNT, TOKEN_URI};
use ou_security_connectors::testing::{
    answer, field_of, json_of, path_of, query_of, timed_out, FakeApi,
};
use ou_security_connectors::{
    connector, iso, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSettings, FetchOptions,
    FetchPurpose, FetchResult, FetchWindow, HttpRequest, HttpResponse, Provider, TestOptions,
    TestResult, TransportError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration as StdDuration;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ACCESS_TOKEN: &str = "ya29.c.b0AXv0zTFakeSecOpsAccessToken";
const INSTANCE: &str =
    "projects/acme-security/locations/us/instances/3f0c8b2a-9d1e-4c7b-8a6f-5e4d3c2b1a09";
const INSTANCE_PATH: &str =
    "/v1alpha/projects/acme-security/locations/us/instances/3f0c8b2a-9d1e-4c7b-8a6f-5e4d3c2b1a09";
const API_HOST: &str = "https://us-chronicle.googleapis.com";

/// A Google SecOps tenant: its detections, Google's own rules' and its alerts view, and what it
/// refuses.
struct Tenant {
    account: Arc<ServiceAccount>,
    rules: Vec<Value>,
    curated: BTreeMap<&'static str, Vec<Value>>,
    alerts: Vec<Value>,
    /// The most a page of a search holds, whatever is asked.
    page_size: usize,
    /// The most alerts one answer of the alerts view holds; more is "too many".
    view_ceiling: usize,
    /// Every page of the rule search says there is another.
    endless: bool,
    /// What a route answers instead, by its method's name.
    refused: HashMap<&'static str, HttpResponse>,
    /// What one curated rule's search answers instead.
    refused_rule: HashMap<&'static str, HttpResponse>,
    /// How many tokens were given.
    tokens: Arc<Mutex<usize>>,
    /// The alerts view's answer instead of the stream, as a body.
    view_body: Option<String>,
}

impl Tenant {
    fn new(account: &Arc<ServiceAccount>) -> Self {
        Self {
            account: Arc::clone(account),
            rules: Vec::new(),
            curated: BTreeMap::new(),
            alerts: Vec::new(),
            page_size: 1000,
            view_ceiling: 1000,
            endless: false,
            refused: HashMap::new(),
            refused_rule: HashMap::new(),
            tokens: Arc::new(Mutex::new(0)),
            view_body: None,
        }
    }

    fn serve(self) -> Arc<FakeApi> {
        FakeApi::new(move |request, _| self.answer(request))
    }

    fn answer(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if request.url == TOKEN_URI {
            return Ok(self.token(request));
        }
        if request.header_value("Authorization") != Some(&format!("Bearer {ACCESS_TOKEN}")) {
            return Ok(google_error(
                401,
                "UNAUTHENTICATED",
                "Request had invalid authentication credentials.",
                None,
            ));
        }
        let path = path_of(request);
        if !request.url.starts_with(API_HOST) || !path.starts_with(INSTANCE_PATH) {
            return Ok(answer(
                404,
                &json!("The requested URL was not found on this server."),
            ));
        }
        let route = path.rsplit(':').next().unwrap_or("");
        if let Some(refusal) = self.refused.get(route) {
            return Ok(refusal.clone());
        }
        Ok(match route {
            "legacySearchDetections" => self.search(&self.rules, "detections", request),
            "legacySearchCuratedDetections" => {
                let rule = query_of(request, "ruleId").unwrap_or_default();
                if let Some(refusal) = self.refused_rule.get(rule.as_str()) {
                    return Ok(refusal.clone());
                }
                let detections = self.curated.get(rule.as_str()).cloned().unwrap_or_default();
                self.search(&detections, "curatedDetections", request)
            }
            "countAllCuratedRuleSetDetections" => self.counts(request),
            "legacyFetchAlertsView" => self.view(request),
            _ => answer(404, &json!("not found")),
        })
    }

    fn token(&self, request: &HttpRequest) -> HttpResponse {
        let Some(claims) = self.account.claims(request) else {
            return answer(
                400,
                &json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature." }),
            );
        };
        let expected = (
            ACCOUNT,
            "https://www.googleapis.com/auth/cloud-platform",
            TOKEN_URI,
        );
        if (
            claims["iss"].as_str(),
            claims["scope"].as_str(),
            claims["aud"].as_str(),
        ) != (Some(expected.0), Some(expected.1), Some(expected.2))
        {
            return answer(
                400,
                &json!({ "error": "invalid_scope", "error_description": "Bad claims." }),
            );
        }
        *self.tokens.lock() += 1;
        answer(
            200,
            &json!({ "access_token": ACCESS_TOKEN, "expires_in": 3599, "token_type": "Bearer" }),
        )
    }

    /// A search over `list`, newest first by its basis, a page at a time.
    fn search(&self, list: &[Value], key: &str, request: &HttpRequest) -> HttpResponse {
        let (start, end) = (
            moment(query_of(request, "startTime")),
            moment(query_of(request, "endTime")),
        );
        let field = match query_of(request, "listBasis").as_deref() {
            Some("CREATED_TIME") => "createdTime",
            Some("DETECTION_TIME") => "detectionTime",
            _ => return google_error(400, "INVALID_ARGUMENT", "listBasis is required", None),
        };
        let alerting = query_of(request, "alertState").as_deref() == Some("ALERTING");
        let mut matched: Vec<&Value> = list
            .iter()
            .filter(|record| within(record, field, start, end))
            .filter(|record| !alerting || record["detection"][0]["alertState"] == "ALERTING")
            .collect();
        matched.sort_by(|a, b| b[field].as_str().cmp(&a[field].as_str()));
        let asked: usize = query_of(request, "pageSize")
            .and_then(|size| size.parse().ok())
            .unwrap_or(1000);
        let size = asked.min(self.page_size);
        let offset: usize = query_of(request, "pageToken")
            .and_then(|token| token.strip_prefix("page-")?.parse().ok())
            .unwrap_or(0);
        let page: Vec<&Value> = matched.iter().skip(offset).take(size).copied().collect();
        let mut body = serde_json::Map::new();
        if !page.is_empty() {
            body.insert(key.to_owned(), json!(page));
        }
        if (self.endless && key == "detections") || offset + size < matched.len() {
            body.insert(
                "nextPageToken".to_owned(),
                json!(format!("page-{}", offset + size)),
            );
        }
        answer(200, &Value::Object(body))
    }

    fn counts(&self, request: &HttpRequest) -> HttpResponse {
        let body = json_of(request);
        let (start, end) = (
            moment(body["interval"]["startTime"].as_str().map(str::to_owned)),
            moment(body["interval"]["endTime"].as_str().map(str::to_owned)),
        );
        let counts: Vec<Value> = self
            .curated
            .iter()
            .filter_map(|(rule, detections)| {
                let count = detections.iter().filter(|d| within(d, "createdTime", start, end)).count();
                (count > 0).then(|| json!({
                    "curatedRule": format!("projects/acme-security/locations/us/instances/x/curatedRuleSets/cs_1/curatedRules/{rule}"),
                    "precision": "PRECISE",
                    "count": count.to_string()
                }))
            })
            .collect();
        if counts.is_empty() {
            return answer(200, &json!({}));
        }
        answer(200, &json!({ "curatedRuleCounts": counts }))
    }

    /// The alerts view: a stream of chunks, the alerts two levels down.
    fn view(&self, request: &HttpRequest) -> HttpResponse {
        if let Some(body) = &self.view_body {
            return HttpResponse::new(200, body.clone(), BTreeMap::new());
        }
        let (start, end) = (
            moment(query_of(request, "timeRange.startTime")),
            moment(query_of(request, "timeRange.endTime")),
        );
        let with_others = query_of(request, "includeNonAlertingDetections").as_deref()
            == Some("ALERTS_FEATURE_PREFERENCE_ENABLED");
        let most: usize = query_of(request, "alertListOptions.maxReturnedAlerts")
            .and_then(|most| most.parse().ok())
            .unwrap_or(1000);
        let matched: Vec<&Value> = self
            .alerts
            .iter()
            .filter(|alert| within(alert, "detectionTime", start, end))
            .filter(|alert| with_others || alert["detection"][0]["alertState"] == "ALERTING")
            .collect();
        let returned: Vec<&Value> = matched
            .iter()
            .take(most.min(self.view_ceiling))
            .copied()
            .collect();
        let mut last = json!({
            "baselineAlertsCount": matched.len(),
            "filteredAlertsCount": matched.len(),
            "complete": true,
            "progress": 1
        });
        if !returned.is_empty() {
            last["alerts"] = json!({ "alerts": returned });
        }
        if matched.len() > self.view_ceiling {
            last["tooManyAlerts"] = json!(true);
        }
        answer(
            200,
            &json!([{ "progress": 0.5, "validBaselineQuery": true }, last]),
        )
    }
}

fn moment(text: Option<String>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&text?)
        .ok()
        .map(|at| at.to_utc())
}

fn within(
    record: &Value,
    field: &str,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
) -> bool {
    let at = moment(record[field].as_str().map(str::to_owned));
    matches!((at, start, end), (Some(at), Some(start), Some(end)) if at >= start && at < end)
}

fn google_error(code: u16, status: &str, message: &str, reason: Option<Value>) -> HttpResponse {
    let mut error = json!({ "code": code, "message": message, "status": status });
    if let Some(reason) = reason {
        error["details"] = json!([reason]);
    }
    answer(code, &json!({ "error": error }))
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.to_utc())
        .unwrap_or_default()
}

/// A rule's detection, made at `created`, of what happened at `detected`.
fn detection(id: &str, created: DateTime<Utc>, detected: DateTime<Utc>, alerting: bool) -> Value {
    json!({
        "id": id,
        "type": "RULE_DETECTION",
        "createdTime": iso(created),
        "detectionTime": iso(detected),
        "detection": [{
            "ruleName": format!("rule of {id}"),
            "ruleId": "ru_7b0c1e5a",
            "alertState": if alerting { "ALERTING" } else { "NOT_ALERTING" },
            "ruleLabels": [{ "key": "severity", "value": "High" }]
        }],
        "collectionElements": [{ "label": "e", "references": [{ "event": {
            "metadata": { "eventType": "USER_LOGIN" },
            "principal": { "hostname": "ws-042", "ip": ["10.20.0.42"] }
        } }] }]
    })
}

fn settings(account: &ServiceAccount, alerting_only: bool) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::GoogleSecOps,
        config: members(json!({ "region": "us", "instanceResourceName": INSTANCE })),
        secrets: members(json!({ "serviceAccountJson": account.json })),
        alerting_only,
        blocking: None,
    }
}

/// A poll's window: five minutes, shorter than the day the late-alert sweep reads before it.
fn polled() -> FetchWindow {
    let end = at("2026-09-15T12:05:00Z");
    FetchWindow {
        start: end - Duration::minutes(5),
        end,
    }
}

fn options(purpose: FetchPurpose) -> FetchOptions {
    let budget = connector(
        Provider::GoogleSecOps,
        FakeApi::new(|_, _| Err(timed_out())),
    )
    .fetch_budget();
    FetchOptions {
        max_requests: budget.max_requests.unwrap_or(20),
        max_events: budget.max_events.unwrap_or(10_000),
        request_timeout: StdDuration::from_secs(60),
        sample_limit: 5,
        purpose,
        max_duration: budget.max_duration,
        poll_interval_in_minutes: 5,
    }
}

async fn fetch(
    api: &Arc<FakeApi>,
    account: &ServiceAccount,
    alerting_only: bool,
    window: FetchWindow,
    options: &FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    let secops = connector(Provider::GoogleSecOps, api.clone());
    secops
        .fetch_events(&settings(account, alerting_only), window, options)
        .await
}

async fn test(api: &Arc<FakeApi>, settings: &ConnectorSettings, skip: bool) -> TestResult {
    let options = TestOptions {
        request_timeout: StdDuration::from_secs(20),
        skip_availability: skip,
    };
    connector(Provider::GoogleSecOps, api.clone())
        .test_connection(settings, &options)
        .await
}

fn route_of(request: &HttpRequest) -> String {
    if request.url == TOKEN_URI {
        return "token".to_owned();
    }
    path_of(request).rsplit(':').next().unwrap_or("").to_owned()
}

fn routes(api: &FakeApi) -> Vec<String> {
    api.requests().iter().map(route_of).collect()
}

fn check<'a>(checks: &'a [ConnectorCheck], key: &str) -> Option<&'a ConnectorCheck> {
    checks.iter().find(|check| check.key == key)
}

fn statuses(checks: &[ConnectorCheck]) -> Vec<(String, CheckStatus)> {
    checks
        .iter()
        .map(|check| (check.key.clone(), check.status))
        .collect()
}

#[tokio::test]
async fn a_poll_reads_three_passes_and_puts_them_together_by_id() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    // Made in the window, about an hour before: what a cursor over detection time would lose.
    tenant.rules = vec![
        detection(
            "de_rule_1",
            window.start + Duration::minutes(1),
            window.start - Duration::minutes(60),
            true,
        ),
        detection(
            "de_shared",
            window.start + Duration::minutes(2),
            window.start + Duration::minutes(1),
            true,
        ),
    ];
    tenant.curated.insert(
        "ur_ati_ip",
        vec![detection(
            "de_curated_1",
            window.start + Duration::minutes(3),
            window.start,
            true,
        )],
    );
    tenant.alerts = vec![
        detection(
            "de_shared",
            window.start + Duration::minutes(2),
            window.start + Duration::minutes(1),
            true,
        ),
        detection(
            "de_alert_1",
            window.start + Duration::minutes(4),
            window.start + Duration::minutes(2),
            true,
        ),
        // Detected the day before, readable only now: the late-alert sweep's.
        detection(
            "de_late",
            window.start + Duration::minutes(4),
            window.start - Duration::hours(3),
            true,
        ),
    ];
    let api = tenant.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;

    let mut ids: Vec<&str> = read
        .events
        .iter()
        .map(|event| event.event_uid.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "de_alert_1",
            "de_curated_1",
            "de_late",
            "de_rule_1",
            "de_shared"
        ]
    );
    assert_eq!(
        (read.fetched_count, read.rejected_count, read.failed_count),
        (5, 0, 0)
    );
    assert!(read.complete);
    assert_eq!(read.resume_after, None);
    // One sign-in, then the rule search, the curated count and search, the alerts view and the sweep.
    assert_eq!(
        routes(&api),
        vec![
            "token",
            "legacySearchDetections",
            "countAllCuratedRuleSetDetections",
            "legacySearchCuratedDetections",
            "legacyFetchAlertsView",
            "legacyFetchAlertsView"
        ]
    );
    assert_eq!(read.request_count, 5);
    assert_eq!(
        statuses(&read.checks),
        vec![
            ("read-rule-detections".to_owned(), CheckStatus::Pass),
            ("read-curated-detections".to_owned(), CheckStatus::Pass),
            ("read-alerts-view".to_owned(), CheckStatus::Pass),
            ("read-late-alerts-view".to_owned(), CheckStatus::Pass),
        ]
    );
    let said: Vec<&str> = read
        .checks
        .iter()
        .map(|check| check.message.as_str())
        .collect();
    assert_eq!(
        said[0],
        "2 rule detections returned for the window by created time."
    );
    assert_eq!(said[1], "1 curated rule detections returned for the window by created time (1 of 1 curated rule with recent detections searched).");
    assert_eq!(said[2], "2 alerts returned by detection time. The configured Google SecOps instance is reachable and allows reading detections.");
    assert_eq!(said[3], "1 alerts returned with a detection time from 2026-09-14T12:05:00.000Z to 2026-09-15T12:00:00.000Z, before the window, so alerts Google made readable after their detection time are imported.");
    let details = Value::Object(read.details.clone().unwrap_or_default());
    assert_eq!(
        details,
        json!({
            "basis": "created-time",
            "sourceCounts": { "ruleDetections": 2, "curatedDetections": 1, "alertsView": 2, "lateAlertsView": 1 },
            "curatedRulesWithDetections": 1,
            "creationLag": { "measured": 4, "lateCount": 1, "maxLagMinutes": 61 },
            "includeNonAlertingDetections": false
        })
    );
    // An hour after what it found: why a poll goes by created time.
    assert_eq!(
        read.warnings,
        vec!["1 of 4 detections were created more than 6 minutes after their detection time (up to 61 minutes). This is why the connector polls by created time: a cursor over detection time would already have moved past them."]
    );
    let event = read
        .events
        .iter()
        .find(|event| event.event_uid == "de_rule_1")
        .ok_or("no event")?;
    assert_eq!(
        (event.class_uid, event.severity_name.as_str()),
        (2004, "High")
    );
    assert_eq!(
        (event.vendor_name.as_str(), event.product_name.as_str()),
        ("Google", "Google SecOps")
    );
    assert_eq!(event.principal_host, "ws-042");
    Ok(())
}

#[tokio::test]
async fn a_poll_asks_google_as_node_did() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.curated.insert(
        "ur_ati_ip",
        vec![detection(
            "de_c",
            window.start + Duration::minutes(1),
            window.start,
            true,
        )],
    );
    let api = tenant.serve();
    fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let requests = api.requests();

    let sign_in = &requests[0];
    assert_eq!(
        (sign_in.method.as_str(), sign_in.url.as_str()),
        ("POST", TOKEN_URI)
    );
    assert_eq!(
        field_of(sign_in, "grant_type").as_deref(),
        Some("urn:ietf:params:oauth:grant-type:jwt-bearer")
    );
    let claims = account
        .claims(sign_in)
        .ok_or("the sign-in is not signed by the key")?;
    assert_eq!(claims["iss"], ACCOUNT);
    assert_eq!(
        claims["scope"],
        "https://www.googleapis.com/auth/cloud-platform"
    );
    assert_eq!(claims["aud"], TOKEN_URI);
    // Signed a minute in the past, for an hour, Google's longest.
    let issued = claims["iat"].as_i64().unwrap_or_default();
    assert_eq!(claims["exp"].as_i64(), Some(issued + 3600));
    assert!((Utc::now().timestamp() - 60 - issued).abs() < 5);

    for request in &requests[1..] {
        assert_eq!(
            request.header_value("Authorization"),
            Some(format!("Bearer {ACCESS_TOKEN}").as_str())
        );
        assert_eq!(request.header_value("Accept"), Some("application/json"));
        // A page of detections holds their events: it is read past the usual 20 MB.
        assert_eq!(request.max_response_bytes, Some(128 * 1024 * 1024));
        assert_eq!(request.timeout, StdDuration::from_secs(60));
    }
    let query = |index: usize| {
        let url = url::Url::parse(&requests[index].url).ok();
        url.map(|url| {
            url.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    };
    let pairs = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        requests[1].url.split('?').next(),
        Some(format!("{API_HOST}{INSTANCE_PATH}/legacy:legacySearchDetections").as_str())
    );
    assert_eq!(
        query(1),
        pairs(&[
            ("ruleId", "-"),
            ("startTime", "2026-09-15T12:00:00.000Z"),
            ("endTime", "2026-09-15T12:05:00.000Z"),
            ("listBasis", "CREATED_TIME"),
            ("pageSize", "1000"),
            ("alertState", "ALERTING"),
        ])
    );
    // The curated rules are counted from a week before the window to its end.
    assert_eq!(requests[2].method.as_str(), "POST");
    assert_eq!(
        requests[2].url,
        format!("{API_HOST}{INSTANCE_PATH}:countAllCuratedRuleSetDetections")
    );
    assert_eq!(
        requests[2].header_value("Content-Type"),
        Some("application/json")
    );
    assert_eq!(
        json_of(&requests[2]),
        json!({ "interval": { "startTime": "2026-09-08T12:00:00.000Z", "endTime": "2026-09-15T12:05:00.000Z" } })
    );
    // A curated rule is searched by its own id: the curated route has no wildcard.
    assert_eq!(
        requests[3].url.split('?').next(),
        Some(format!("{API_HOST}{INSTANCE_PATH}/legacy:legacySearchCuratedDetections").as_str())
    );
    assert_eq!(
        query_of(&requests[3], "ruleId").as_deref(),
        Some("ur_ati_ip")
    );
    assert_eq!(
        query(4),
        pairs(&[
            ("timeRange.startTime", "2026-09-15T12:00:00.000Z"),
            ("timeRange.endTime", "2026-09-15T12:05:00.000Z"),
            ("snapshotQuery", ""),
            ("alertListOptions.maxReturnedAlerts", "1000"),
            (
                "includeNonAlertingDetections",
                "ALERTS_FEATURE_PREFERENCE_DISABLED"
            ),
        ])
    );
    // The sweep of the day before: alerts only, ending where the window's read begins.
    assert_eq!(
        query_of(&requests[5], "timeRange.startTime").as_deref(),
        Some("2026-09-14T12:05:00.000Z")
    );
    assert_eq!(
        query_of(&requests[5], "timeRange.endTime").as_deref(),
        Some("2026-09-15T12:00:00.000Z")
    );
    assert_eq!(
        query_of(&requests[5], "includeNonAlertingDetections").as_deref(),
        Some("ALERTS_FEATURE_PREFERENCE_DISABLED")
    );

    // Detections selected: both alert states, everywhere but the sweep.
    let both = Tenant::new(&account).serve();
    fetch(&both, &account, false, window, &options(FetchPurpose::Poll)).await?;
    let asked = both.requests();
    assert_eq!(query_of(&asked[1], "alertState"), None);
    assert_eq!(
        query_of(&asked[3], "includeNonAlertingDetections").as_deref(),
        Some("ALERTS_FEATURE_PREFERENCE_ENABLED")
    );
    assert_eq!(
        query_of(&asked[4], "includeNonAlertingDetections").as_deref(),
        Some("ALERTS_FEATURE_PREFERENCE_DISABLED")
    );
    Ok(())
}

#[tokio::test]
async fn a_preview_reads_by_created_and_by_detection_time_and_sweeps_nothing() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.rules = vec![
        detection(
            "de_made_now",
            window.start + Duration::minutes(1),
            window.start - Duration::days(2),
            true,
        ),
        detection(
            "de_seen_then",
            window.start - Duration::days(1),
            window.start + Duration::minutes(1),
            true,
        ),
    ];
    let api = tenant.serve();
    for purpose in [FetchPurpose::Preview, FetchPurpose::Backfill] {
        let read = fetch(&api, &account, true, window, &options(purpose)).await?;
        let mut ids: Vec<&str> = read
            .events
            .iter()
            .map(|event| event.event_uid.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["de_made_now", "de_seen_then"]);
        assert_eq!(
            read.checks[0].message,
            "2 rule detections returned for the window by created and detection time."
        );
        assert_eq!(
            read.checks[0].name,
            "Read rule detections by created and detection time"
        );
        assert!(check(&read.checks, "read-late-alerts-view").is_none());
        assert_eq!(
            read.details.as_ref().and_then(|d| d.get("basis")),
            Some(&json!("detection-time"))
        );
    }
    let bases: Vec<String> = api
        .requests()
        .iter()
        .filter(|request| route_of(request) == "legacySearchDetections")
        .filter_map(|request| query_of(request, "listBasis"))
        .collect();
    assert_eq!(
        bases,
        vec![
            "CREATED_TIME",
            "DETECTION_TIME",
            "CREATED_TIME",
            "DETECTION_TIME"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_search_follows_its_pages_and_stops_at_its_own_budget() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.page_size = 2;
    tenant.rules = (0..5)
        .map(|i| {
            detection(
                &format!("de_{i}"),
                window.start + Duration::seconds(10 * i),
                window.start,
                true,
            )
        })
        .collect();
    let api = tenant.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    assert_eq!(read.events.len(), 5);
    let tokens: Vec<Option<String>> = api
        .requests()
        .iter()
        .filter(|request| route_of(request) == "legacySearchDetections")
        .map(|request| query_of(request, "pageToken"))
        .collect();
    assert_eq!(
        tokens,
        vec![None, Some("page-2".to_owned()), Some("page-4".to_owned())]
    );
    assert!(read.complete);

    // A search that never ends stops at its 20 pages, says so, and leaves the others their own.
    let mut endless = Tenant::new(&account);
    endless.endless = true;
    endless.alerts = vec![detection(
        "de_alert",
        window.start + Duration::minutes(1),
        window.start + Duration::minutes(1),
        true,
    )];
    let api = endless.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let searched = routes(&api)
        .iter()
        .filter(|route| *route == "legacySearchDetections")
        .count();
    assert_eq!(searched, 20);
    assert!(!read.complete);
    let rules = check(&read.checks, "read-rule-detections").ok_or("no rule check")?;
    assert_eq!(rules.status, CheckStatus::Warn);
    assert_eq!(rules.message, "0 rule detections returned for the window by created time. The pass was stopped by the request budget after 20 requests.");
    assert!(read.warnings.contains(&"Read rule detections by created time was stopped by the request budget after 20 requests.".to_owned()));
    assert_eq!(
        read.events
            .iter()
            .map(|e| e.event_uid.as_str())
            .collect::<Vec<_>>(),
        vec!["de_alert"]
    );
    assert_eq!(
        check(&read.checks, "read-alerts-view").map(|c| c.status),
        Some(CheckStatus::Pass)
    );
    Ok(())
}

#[tokio::test]
async fn an_alerts_view_it_cuts_is_read_in_halves_down_to_a_second() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.view_ceiling = 2;
    tenant.alerts = (0..4)
        .map(|i| {
            detection(
                &format!("de_a{i}"),
                window.end,
                window.start + Duration::seconds(30 + 60 * i),
                true,
            )
        })
        .collect();
    let api = tenant.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let mut ids: Vec<&str> = read.events.iter().map(|e| e.event_uid.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["de_a0", "de_a1", "de_a2", "de_a3"]);
    assert!(read.complete);
    // The older half first, then the newer, each half contiguous.
    let stretches: Vec<(String, String)> = api
        .requests()
        .iter()
        .filter(|request| route_of(request) == "legacyFetchAlertsView")
        .filter_map(|request| {
            Some((
                query_of(request, "timeRange.startTime")?,
                query_of(request, "timeRange.endTime")?,
            ))
        })
        .collect();
    assert_eq!(
        stretches[..3],
        [
            (
                "2026-09-15T12:00:00.000Z".to_owned(),
                "2026-09-15T12:05:00.000Z".to_owned()
            ),
            (
                "2026-09-15T12:00:00.000Z".to_owned(),
                "2026-09-15T12:02:30.000Z".to_owned()
            ),
            (
                "2026-09-15T12:02:30.000Z".to_owned(),
                "2026-09-15T12:05:00.000Z".to_owned()
            ),
        ]
    );
    assert!(read.warnings.contains(&"Google limited the alerts view response for 2026-09-15T12:00:00.000Z to 2026-09-15T12:05:00.000Z, so it was split into smaller windows 1 time.".to_owned()));

    // Three alerts in one second: cut there still, it is said unread and the poll is incomplete.
    let mut packed = Tenant::new(&account);
    packed.view_ceiling = 2;
    let second = at("2026-09-15T12:00:01Z");
    packed.alerts = (0..3)
        .map(|i| detection(&format!("de_p{i}"), window.end, second, true))
        .collect();
    let api = packed.serve();
    let two_seconds = FetchWindow {
        start: at("2026-09-15T12:00:00Z"),
        end: at("2026-09-15T12:00:02Z"),
    };
    let read = fetch(
        &api,
        &account,
        true,
        two_seconds,
        &options(FetchPurpose::Preview),
    )
    .await?;
    assert!(!read.complete);
    let view = check(&read.checks, "read-alerts-view").ok_or("no view check")?;
    assert_eq!(view.status, CheckStatus::Warn);
    assert!(view
        .message
        .ends_with("Google did not return part of the window."));
    let unread = "Google still truncated a one-second window of the alerts view, so some alerts in it were not read.";
    assert_eq!(read.warnings.iter().filter(|w| *w == unread).count(), 1);
    Ok(())
}

#[tokio::test]
async fn the_late_alert_sweep_reads_newest_first_and_never_holds_the_cursor() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    // Every answer of the day before is cut: the sweep splits until its budget is spent.
    tenant.view_ceiling = 0;
    tenant.alerts = vec![detection(
        "de_old",
        window.end,
        window.start - Duration::hours(5),
        true,
    )];
    let api = tenant.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let views: Vec<(String, String)> = api
        .requests()
        .iter()
        .filter(|request| route_of(request) == "legacyFetchAlertsView")
        .filter_map(|request| {
            Some((
                query_of(request, "timeRange.startTime")?,
                query_of(request, "timeRange.endTime")?,
            ))
        })
        .collect();
    // The window's own read, then the sweep: its newer half before the older.
    assert_eq!(views.len(), 16);
    assert_eq!(
        views[1],
        (
            "2026-09-14T12:05:00.000Z".to_owned(),
            "2026-09-15T12:00:00.000Z".to_owned()
        )
    );
    assert_eq!(
        views[2],
        (
            "2026-09-15T00:02:30.000Z".to_owned(),
            "2026-09-15T12:00:00.000Z".to_owned()
        )
    );
    // A sweep a budget stopped is said, and the poll is still complete.
    assert!(read.complete);
    let sweep = check(&read.checks, "read-late-alerts-view").ok_or("no sweep check")?;
    assert_eq!(sweep.status, CheckStatus::Warn);
    assert!(sweep
        .message
        .ends_with("The pass was stopped by the request budget after 15 requests."));
    assert!(read.warnings.contains(
        &"Read late alerts by detection time was stopped by the request budget after 15 requests."
            .to_owned()
    ));

    // A first poll, whose window reaches back a day already, sweeps nothing.
    let first = FetchWindow {
        start: window.end - Duration::days(1),
        end: window.end,
    };
    let api = Tenant::new(&account).serve();
    let read = fetch(&api, &account, true, first, &options(FetchPurpose::Poll)).await?;
    assert!(check(&read.checks, "read-late-alerts-view").is_none());

    // A sweep Google refuses is a warning, and the poll goes on.
    let refused = Tenant::new(&account);
    let views = Mutex::new(0);
    let api = FakeApi::new(move |request, _| {
        if route_of(request) == "legacyFetchAlertsView" {
            let mut seen = views.lock();
            *seen += 1;
            if *seen == 2 {
                return Ok(google_error(
                    429,
                    "RESOURCE_EXHAUSTED",
                    "Quota exceeded.",
                    None,
                ));
            }
        }
        refused.answer(request)
    });
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    assert!(read.complete);
    let sweep = check(&read.checks, "read-late-alerts-view").ok_or("no sweep check")?;
    assert_eq!(sweep.status, CheckStatus::Warn);
    assert!(sweep
        .message
        .starts_with("Google SecOps alerts fetch failed (HTTP 429): "));
    assert!(read.warnings.iter().any(|w| w.starts_with("The late-alert sweep of the alerts view could not be read, so alerts Google made readable more than one poll after their detection time may be missing from this poll: Google SecOps alerts fetch failed (HTTP 429)")));
    Ok(())
}

#[tokio::test]
async fn curated_rules_are_read_busiest_first_and_one_google_cannot_find_is_a_warning() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let made = window.start + Duration::minutes(1);
    let mut tenant = Tenant::new(&account);
    tenant
        .curated
        .insert("ur_alpha", vec![detection("de_alpha", made, made, true)]);
    tenant.curated.insert(
        "ur_beta",
        (0..3)
            .map(|i| detection(&format!("de_beta{i}"), made, made, true))
            .collect(),
    );
    tenant
        .curated
        .insert("ur_gone", vec![detection("de_gone", made, made, true)]);
    tenant.refused_rule.insert(
        "ur_gone",
        google_error(404, "NOT_FOUND", "Curated rule not found.", None),
    );
    let api = tenant.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let searched: Vec<String> = api
        .requests()
        .iter()
        .filter(|request| route_of(request) == "legacySearchCuratedDetections")
        .filter_map(|request| query_of(request, "ruleId"))
        .collect();
    assert_eq!(searched, vec!["ur_beta", "ur_alpha", "ur_gone"]);
    let curated = check(&read.checks, "read-curated-detections").ok_or("no curated check")?;
    assert_eq!(curated.status, CheckStatus::Warn);
    assert_eq!(curated.message, "4 curated rule detections returned for the window by created time (3 of 3 curated rules with recent detections searched, 1 could not be read). Google did not return part of the window.");
    assert!(read.warnings.contains(&"Detections of curated rule ur_gone could not be read (HTTP 404); the other curated rules were still read.".to_owned()));
    // Re-reading would not make that rule readable: the poll is complete.
    assert!(read.complete);
    assert_eq!(read.events.len(), 4);

    // A tenant without curated rules: a warning, and the rest is still read.
    let mut unentitled = Tenant::new(&account);
    unentitled.refused.insert(
        "countAllCuratedRuleSetDetections",
        google_error(
            403,
            "PERMISSION_DENIED",
            "Permission denied on curated rule sets.",
            None,
        ),
    );
    unentitled.alerts = vec![detection("de_alert", made, made, true)];
    let api = unentitled.serve();
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    let curated = check(&read.checks, "read-curated-detections").ok_or("no curated check")?;
    assert_eq!(curated.status, CheckStatus::Warn);
    assert!(curated
        .message
        .starts_with("Google SecOps curated rule detection counts failed (HTTP 403): "));
    assert_eq!(curated.details, Some(json!({ "httpStatus": 403 })));
    assert!(read.warnings.contains(&"Curated rule detections could not be read (HTTP 403); this tenant may not have curated rule access. Rule detections and the alerts view were still read.".to_owned()));
    assert_eq!(read.events.len(), 1);
    assert_eq!(
        read.details.as_ref().and_then(|d| d.get("sourceCounts")),
        Some(
            &json!({ "ruleDetections": 0, "curatedDetections": 0, "alertsView": 1, "lateAlertsView": 0 })
        )
    );

    // Any other failure of a curated rule's search fails the read, with what had run.
    let mut failing = Tenant::new(&account);
    failing
        .curated
        .insert("ur_alpha", vec![detection("de_alpha", made, made, true)]);
    failing.refused_rule.insert(
        "ur_alpha",
        google_error(500, "INTERNAL", "Internal error encountered.", None),
    );
    let api = failing.serve();
    let failed = fetch(&api, &account, true, window, &options(FetchPurpose::Poll))
        .await
        .err()
        .ok_or("the read did not fail")?;
    assert!(failed
        .message()
        .starts_with("Google SecOps detections search failed (HTTP 500): "));
    assert_eq!(failed.status(), Some(500));
    assert_eq!(
        statuses(failed.checks()),
        vec![
            ("read-rule-detections".to_owned(), CheckStatus::Pass),
            ("read-curated-detections".to_owned(), CheckStatus::Fail)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_pass_google_refuses_fails_the_read_with_the_passes_that_ran() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.rules = vec![detection(
        "de_rule",
        window.start + Duration::minutes(1),
        window.start,
        true,
    )];
    let refusal = google_error(
        403,
        "PERMISSION_DENIED",
        "Permission 'chronicle.legacies.legacyFetchAlertsView' denied on resource",
        Some(json!({
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": "IAM_PERMISSION_DENIED",
            "domain": "chronicle.googleapis.com",
            "metadata": { "permission": "chronicle.legacies.legacyFetchAlertsView", "resource": INSTANCE }
        })),
    );
    let body = refusal.body_text.clone();
    tenant.refused.insert("legacyFetchAlertsView", refusal);
    let api = tenant.serve();
    let failed = fetch(&api, &account, true, window, &options(FetchPurpose::Poll))
        .await
        .err()
        .ok_or("the read did not fail")?;
    assert_eq!(
        failed.message(),
        format!("Google SecOps alerts fetch failed (HTTP 403): {body} — The service account lacks chronicle.legacies.legacyFetchAlertsView on {INSTANCE}. Grant roles/chronicle.viewer, which includes legacySearchDetections, legacySearchCuratedDetections, countAllCuratedRuleSetDetections and legacyFetchAlertsView (roles/chronicle.admin if Viewer is not enough on this tenant).")
    );
    assert_eq!(failed.status(), Some(403));
    assert_eq!(
        statuses(failed.checks()),
        vec![
            ("read-rule-detections".to_owned(), CheckStatus::Pass),
            ("read-curated-detections".to_owned(), CheckStatus::Pass),
            ("read-alerts-view".to_owned(), CheckStatus::Fail),
        ]
    );
    let summary = failed.summary().ok_or("no summary")?;
    assert_eq!((summary.request_count, summary.fetched_count), (3, 1));
    assert_eq!(
        summary.details.clone().map(Value::Object),
        Some(json!({
            "basis": "created-time",
            "sourceCounts": { "ruleDetections": 1, "curatedDetections": 0, "alertsView": 0 },
            "includeNonAlertingDetections": false
        }))
    );

    // Each refusal says what it most likely means.
    for (refusal, hint) in [
        (google_error(400, "INVALID_ARGUMENT", "Invalid JSON payload received. Unknown name \"pageSize\": Cannot bind query parameter.", None), "OneUptime sent a query parameter this endpoint does not accept. This is a OneUptime bug, not a credential or permission problem."),
        (google_error(400, "INVALID_ARGUMENT", "Request contains an invalid argument.", None), "Chronicle rejected an argument without identifying which one. Verify the instance resource name and region in Google SecOps, and confirm the running OneUptime image includes the latest connector fixes."),
        (google_error(404, "NOT_FOUND", "Not found", None), "The route did not resolve. Check the region prefix: googleapis.com is a DNS wildcard, so a mistyped region answers with a generic 404 rather than an API error."),
        (google_error(429, "RESOURCE_EXHAUSTED", "Quota exceeded", Some(json!({ "@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "RATE_LIMIT_EXCEEDED", "metadata": { "quota_metric": "chronicle.googleapis.com/legacy_requests", "quota_limit": "LegacyRequestsPerHour" } }))), "Google is rate limiting this service account on chronicle.googleapis.com/legacy_requests (limit LegacyRequestsPerHour). Chronicle quota is per user per hour, so one service account shared across connections collides with itself."),
    ] {
        let mut tenant = Tenant::new(&account);
        tenant.refused.insert("legacySearchDetections", refusal);
        let api = tenant.serve();
        let failed = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await.err().ok_or("the read did not fail")?;
        assert!(failed.message().starts_with("Google SecOps detections search failed (HTTP "), "{}", failed.message());
        assert!(failed.message().ends_with(&format!(" — {hint}")), "{}", failed.message());
        assert_eq!(failed.checks().len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_token_is_kept_while_it_lasts_and_one_refused_is_minted_again_once() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let tenant = Tenant::new(&account);
    let tokens = Arc::clone(&tenant.tokens);
    let api = tenant.serve();
    fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    assert_eq!(*tokens.lock(), 1);

    // A key revoked while its token lasts: the token is refused, a new one asked for once.
    let tenant = Tenant::new(&account);
    let minted = Arc::clone(&tenant.tokens);
    let refused_once = Mutex::new(false);
    let api = FakeApi::new(move |request, _| {
        if route_of(request) == "legacySearchDetections"
            && !std::mem::replace(&mut *refused_once.lock(), true)
        {
            return Ok(google_error(
                401,
                "UNAUTHENTICATED",
                "Request had invalid authentication credentials.",
                None,
            ));
        }
        tenant.answer(request)
    });
    let read = fetch(&api, &account, true, window, &options(FetchPurpose::Poll)).await?;
    assert!(read.complete);
    assert_eq!(*minted.lock(), 2);
    assert_eq!(
        routes(&api)[..4],
        [
            "token",
            "legacySearchDetections",
            "token",
            "legacySearchDetections"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_sign_in_says_who_was_refused_and_what_to_do() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let other = ServiceAccount::new()?;
    // Signed with another key: Google cannot verify it.
    let mut pasted = settings(&account, true);
    pasted
        .secrets
        .insert("serviceAccountJson".to_owned(), json!(other.json));
    let api = Tenant::new(&account).serve();
    let failed = connector(Provider::GoogleSecOps, api.clone())
        .fetch_events(&pasted, polled(), &options(FetchPurpose::Poll))
        .await
        .err()
        .ok_or("the read did not fail")?;
    assert_eq!(
        failed.message(),
        format!("Google token exchange failed (HTTP 400): Google SecOps refused the service account {ACCOUNT} (400, invalid_grant) while signing in: Invalid JWT Signature. The key may have been deleted or disabled, or may have expired: create a new key and save it again.")
    );
    assert_eq!(failed.status(), Some(400));
    // The first pass failed on its first request: it names it.
    assert_eq!(
        statuses(failed.checks()),
        vec![("read-rule-detections".to_owned(), CheckStatus::Fail)]
    );
    assert!(!failed.message().contains(&other.private_key[30..60]));

    for (status, body, said) in [
        (400, json!({ "error": "invalid_grant", "error_description": "Invalid JWT: Token must be a short-lived token (60 minutes) and in a reasonable timeframe. Check your iat and exp values in the JWT claim." }),
         format!("Google SecOps refused the service account {ACCOUNT} (400, invalid_grant) while signing in: Invalid JWT: Token must be a short-lived token (60 minutes) and in a reasonable timeframe. The clock of the server OneUptime runs on may be off: check that it keeps the right time.")),
        (401, json!({ "error": "disabled_client", "error_description": "The OAuth client was disabled." }),
         format!("Google SecOps refused the service account {ACCOUNT} (401, disabled_client) while signing in: The OAuth client was disabled. The service account or its key is disabled: enable it under IAM & Admin > Service Accounts, or create a new key and save it again.")),
        (500, json!({ "error": { "code": 500, "status": "INTERNAL", "message": "" } }),
         "Google SecOps answered 500 (INTERNAL) while signing in, with no error message.".to_owned()),
    ] {
        let api = FakeApi::new(move |request, _| {
            Ok(if request.url == TOKEN_URI { answer(status, &body) } else { answer(404, &json!({})) })
        });
        let failed = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll)).await.err().ok_or("the read did not fail")?;
        assert_eq!(failed.message(), format!("Google token exchange failed (HTTP {status}): {said}"));
    }
    // An answer that is not Google's is kept as it came, and an unusable token is said.
    for (response, said) in [
        (
            HttpResponse::new(
                502,
                "<html><body>Bad gateway</body></html>",
                BTreeMap::new(),
            ),
            "Google token exchange failed (HTTP 502): <html><body>Bad gateway</body></html>",
        ),
        (
            HttpResponse::new(200, "<html>proxy</html>", BTreeMap::new()),
            "Google token exchange returned a non-JSON body.",
        ),
        (
            answer(200, &json!(["token"])),
            "Google token exchange returned a body that is not a JSON object.",
        ),
        (
            answer(200, &json!({ "expires_in": 3599 })),
            "Google token exchange returned no access_token.",
        ),
    ] {
        let api = FakeApi::new(move |request, _| {
            Ok(if request.url == TOKEN_URI {
                response.clone()
            } else {
                answer(404, &json!({}))
            })
        });
        let failed = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll))
            .await
            .err()
            .ok_or("the read did not fail")?;
        assert_eq!(failed.message(), said);
    }
    // No answer in time is said with the deadline, as the docs quote it.
    let api = FakeApi::new(|_, _| Err(timed_out()));
    let failed = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll))
        .await
        .err()
        .ok_or("the read did not fail")?;
    assert_eq!(
        failed.message(),
        "Google SecOps token exchange timed out after 60 seconds with no response."
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_no_page_of_detections_is_an_error_never_nothing_found() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    for (body, said) in [
        (
            "",
            "Google SecOps detections search returned an empty body.",
        ),
        (
            "<html>proxy</html>",
            "Google SecOps detections search returned a non-JSON body.",
        ),
        (
            "[]",
            "Google SecOps detections search returned an unrecognized response shape: []",
        ),
        (
            r#"{"rules":[]}"#,
            r#"Google SecOps detections search returned an unrecognized response shape: {"rules":[]}"#,
        ),
        (
            r#"{"error":{"code":7,"message":"denied","access_token":"ya29.secret"}}"#,
            r#"Google SecOps detections search returned an error in the response: {"code":7,"message":"denied","access_token":"[REDACTED]"}"#,
        ),
    ] {
        let mut tenant = Tenant::new(&account);
        tenant.refused.insert(
            "legacySearchDetections",
            HttpResponse::new(200, body, BTreeMap::new()),
        );
        let api = tenant.serve();
        let failed = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll))
            .await
            .err()
            .ok_or("the read did not fail")?;
        assert_eq!(failed.message(), said);
    }
    // A quiet window is a bare object, and a token that is no text ends the pages.
    let mut quiet = Tenant::new(&account);
    quiet.refused.insert(
        "legacySearchDetections",
        answer(200, &json!({ "nextPageToken": 5 })),
    );
    let api = quiet.serve();
    let read = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll)).await?;
    assert_eq!(
        routes(&api)
            .iter()
            .filter(|r| *r == "legacySearchDetections")
            .count(),
        1
    );
    assert!(read.complete);

    for (body, said) in [
        (
            "",
            "Google SecOps curated rule detection counts returned an empty body.",
        ),
        (
            "nope",
            "Google SecOps curated rule detection counts returned a non-JSON body.",
        ),
        (
            r#"{"curatedRules":[]}"#,
            r#"Google SecOps curated rule detection counts returned an unrecognized response shape: {"curatedRules":[]}"#,
        ),
    ] {
        let mut tenant = Tenant::new(&account);
        tenant.refused.insert(
            "countAllCuratedRuleSetDetections",
            HttpResponse::new(200, body, BTreeMap::new()),
        );
        let api = tenant.serve();
        let failed = fetch(&api, &account, true, polled(), &options(FetchPurpose::Poll))
            .await
            .err()
            .ok_or("the read did not fail")?;
        assert_eq!(failed.message(), said);
    }
    Ok(())
}

#[tokio::test]
async fn the_alerts_stream_is_read_as_google_writes_it_and_an_error_in_it_fails_it() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let alert = |id: &str| detection(id, window.end, window.start + Duration::minutes(1), true);
    let stream = |chunks: Value| chunks.to_string();
    for (body, ids) in [
        // Cumulative chunks say the alerts of the ones before them again: each is kept once, newest.
        (
            stream(
                json!([{ "alerts": { "alerts": [alert("de_1")] }, "progress": 0.5 }, { "alerts": { "alerts": [alert("de_1"), alert("de_2")] }, "complete": true, "baselineAlertsCount": "2" }]),
            ),
            vec!["de_1", "de_2"],
        ),
        // One chunk alone, and the older top-level list.
        (
            stream(
                json!({ "detections": [alert("de_3")], "complete": true, "baselineAlertsCount": 1 }),
            ),
            vec!["de_3"],
        ),
        // Chunks a line apart without the list around them, as something on the way can leave them.
        (
            format!(
                "{}\n{}",
                json!({ "progress": 0.1 }),
                json!({ "alerts": { "alerts": [alert("de_4")] }, "complete": true, "filteredAlertsCount": 1 })
            ),
            vec!["de_4"],
        ),
    ] {
        let mut tenant = Tenant::new(&account);
        tenant.view_body = Some(body);
        let api = tenant.serve();
        let read = fetch(
            &api,
            &account,
            true,
            window,
            &options(FetchPurpose::Preview),
        )
        .await?;
        let mut found: Vec<&str> = read.events.iter().map(|e| e.event_uid.as_str()).collect();
        found.sort_unstable();
        assert_eq!(found, ids);
        assert!(read.complete);
    }
    for (body, said) in [
        ("   ".to_owned(), "Google SecOps alerts fetch returned an empty body.".to_owned()),
        ("{oops".to_owned(), "Google SecOps alerts fetch returned a non-JSON body.".to_owned()),
        ("42".to_owned(), "Google SecOps alerts fetch returned an unexpected response root: 42".to_owned()),
        (stream(json!([{ "rows": [] }])), r#"Google SecOps alerts fetch returned an unrecognized response shape: [{"rows":[]}]"#.to_owned()),
        // An error after good chunks fails the stream: Google puts it last.
        (stream(json!([{ "alerts": { "alerts": [alert("de_1")] } }, { "error": { "code": 8, "message": "Resource exhausted", "status": "RESOURCE_EXHAUSTED" } }])), r#"Google SecOps alerts fetch returned an error in the response stream: {"code":8,"message":"Resource exhausted","status":"RESOURCE_EXHAUSTED"}"#.to_owned()),
        (stream(json!([{ "validSnapshotQuery": false, "queryValidationErrors": [{ "errorText": "bad field", "position": { "line": 1 } }, "unknown function"], "runtimeErrors": [{ "code": 3 }], "complete": true }])), r#"Google SecOps alerts query was rejected by Chronicle on an HTTP 200: validSnapshotQuery=false; bad field; {"position":{"line":1}}; unknown function; {"code":3}"#.to_owned()),
    ] {
        let mut tenant = Tenant::new(&account);
        tenant.view_body = Some(body);
        let api = tenant.serve();
        let failed = fetch(&api, &account, true, window, &options(FetchPurpose::Preview)).await.err().ok_or("the read did not fail")?;
        assert_eq!(failed.message(), said);
    }
    Ok(())
}

#[tokio::test]
async fn a_stream_that_never_completes_is_asked_three_times_and_said_unread() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.view_body = Some(json!([{ "progress": 0.4, "alerts": { "alerts": [detection("de_1", window.end, window.start, true)] } }]).to_string());
    let api = tenant.serve();
    let read = fetch(
        &api,
        &account,
        true,
        window,
        &options(FetchPurpose::Preview),
    )
    .await?;
    assert_eq!(
        routes(&api)
            .iter()
            .filter(|r| *r == "legacyFetchAlertsView")
            .count(),
        3
    );
    assert_eq!(read.events.len(), 1);
    assert!(!read.complete);
    assert!(read.warnings.contains(
        &"Google ended an alerts view response without confirming it was complete.".to_owned()
    ));
    Ok(())
}

#[tokio::test]
async fn a_sample_says_the_rule_both_times_and_whether_google_alerted() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let mut tenant = Tenant::new(&account);
    tenant.rules = vec![
        detection(
            "de_quiet",
            window.start + Duration::minutes(1),
            window.start,
            false,
        ),
        json!({ "id": "x", "kind": "not a detection", "createdTime": iso(window.start + Duration::minutes(2)) }),
    ];
    let api = tenant.serve();
    let read = fetch(&api, &account, false, window, &options(FetchPurpose::Poll)).await?;
    assert_eq!(
        (read.events.len(), read.rejected_count, read.fetched_count),
        (1, 1, 2)
    );
    let sample = &read.samples[0];
    assert_eq!(sample.id, "de_quiet");
    assert_eq!(sample.title, "rule of de_quiet");
    assert_eq!(sample.severity, "High");
    assert_eq!(
        sample.created_time.as_deref(),
        Some("2026-09-15T12:01:00.000Z")
    );
    assert_eq!(
        sample.event_time.as_deref(),
        Some("2026-09-15T12:00:00.000Z")
    );
    assert_eq!(sample.is_alert, Some(false));
    Ok(())
}

#[tokio::test]
async fn a_healthy_tenant_passes_every_check_in_order_and_says_what_there_is() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let now = Utc::now();
    let mut tenant = Tenant::new(&account);
    tenant.rules = vec![
        detection(
            "de_today",
            now - Duration::hours(2),
            now - Duration::hours(3),
            true,
        ),
        detection(
            "de_this_week",
            now - Duration::days(3),
            now - Duration::days(3),
            true,
        ),
        detection(
            "de_quiet",
            now - Duration::hours(1),
            now - Duration::hours(1),
            false,
        ),
    ];
    tenant.curated.insert(
        "ur_small",
        vec![detection(
            "de_c1",
            now - Duration::days(2),
            now - Duration::days(2),
            true,
        )],
    );
    tenant.curated.insert(
        "ur_busy",
        (0..2)
            .map(|i| {
                detection(
                    &format!("de_b{i}"),
                    now - Duration::days(1),
                    now - Duration::days(1),
                    true,
                )
            })
            .collect(),
    );
    tenant.alerts = vec![detection(
        "de_alerted",
        now - Duration::hours(4),
        now - Duration::hours(5),
        true,
    )];
    let api = tenant.serve();
    let tested = test(&api, &settings(&account, true), false).await;
    assert_eq!(
        statuses(&tested.checks),
        vec![
            ("authentication".to_owned(), CheckStatus::Pass),
            ("rule-detections-read".to_owned(), CheckStatus::Pass),
            ("curated-detections-read".to_owned(), CheckStatus::Pass),
            ("alerts-view-read".to_owned(), CheckStatus::Pass),
            ("detections-available".to_owned(), CheckStatus::Pass),
        ]
    );
    let said: Vec<&str> = tested.checks.iter().map(|c| c.message.as_str()).collect();
    assert_eq!(said[0], "Google accepted the service account credentials.");
    assert_eq!(said[1], "Rule detections can be read by created time (1 returned for a one-record probe over the last 24 hours).");
    assert_eq!(said[2], "Curated rule detections can be read by created time: 2 curated rules produced detections in the last 7 days (1 returned for a one-record probe of ur_busy).");
    assert_eq!(
        said[3],
        "The alerts view can be read by detection time (1 matched in the last 24 hours)."
    );
    assert_eq!(said[4], "With the saved Data to import (Alerts only): last 24 hours 1 rule detections created and 1 alerts in the alerts view; last 7 days 2 and 1.");
    assert!(tested
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Pass)
        .all(|c| c.remediation.is_none()));
    let counts = tested.counts.clone().ok_or("no counts")?;
    assert_eq!(
        counts,
        json!({
            "scope": "alerts-only",
            "alertsViewLast24h": 1, "alertsViewLast7d": 1,
            "ruleDetectionsCreatedLast24h": "1", "ruleDetectionsCreatedLast7d": "2",
            "hasMoreLast7d": false,
            "otherScope": {
                "scope": "alerts-and-detections",
                "alertsViewLast24h": 1, "alertsViewLast7d": 1,
                "ruleDetectionsCreatedLast24h": "2", "ruleDetectionsCreatedLast7d": "3",
                "hasMoreLast7d": false
            }
        })
    );
    assert_eq!(tested.checks[4].details.as_ref(), Some(&counts));
    let samples = tested.samples.clone().unwrap_or_default();
    assert_eq!(
        samples.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["de_today", "de_alerted"]
    );
    // A test sample is titled by the finding's words and says nothing of alerting.
    assert_eq!(
        (samples[0].title.as_str(), samples[0].is_alert),
        ("rule of de_today", None)
    );
    // The probes: one record each over the last day, the curated rules counted over the week.
    let requests = api.requests();
    assert_eq!(query_of(&requests[1], "pageSize").as_deref(), Some("1"));
    assert_eq!(query_of(&requests[3], "ruleId").as_deref(), Some("ur_busy"));
    assert_eq!(
        query_of(&requests[4], "alertListOptions.maxReturnedAlerts").as_deref(),
        Some("1")
    );
    for request in &requests[1..] {
        assert_eq!(request.timeout, StdDuration::from_secs(20));
    }
    Ok(())
}

#[tokio::test]
async fn rules_that_detect_without_alerting_are_named_when_only_alerts_are_imported() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let now = Utc::now();
    let mut tenant = Tenant::new(&account);
    tenant.rules = vec![detection(
        "de_quiet",
        now - Duration::hours(1),
        now - Duration::hours(1),
        false,
    )];
    let api = tenant.serve();
    let tested = test(&api, &settings(&account, true), false).await;
    let available = check(&tested.checks, "detections-available").ok_or("no availability")?;
    assert_eq!(available.status, CheckStatus::Warn);
    assert_eq!(available.message, "Nothing is available with the saved Data to import (Alerts only) in the last 7 days, but 1 rule detections and 0 alerts-view records exist with Alerts and Detections selected.");
    assert_eq!(available.remediation.as_deref(), Some("Your rules create detections but alerting is not enabled on them. Edit the connection and select Detections under Data to import, or enable alerting on the rules in Google SecOps."));

    // A quiet tenant is told it is quiet, and a queued test counts nothing.
    let api = Tenant::new(&account).serve();
    let tested = test(&api, &settings(&account, false), false).await;
    let available = check(&tested.checks, "detections-available").ok_or("no availability")?;
    assert_eq!((available.status, available.message.as_str()), (CheckStatus::Warn, "No detections were created in the last 7 days. Polling will import new detections as Google creates them."));
    let api = Tenant::new(&account).serve();
    let queued = test(&api, &settings(&account, true), true).await;
    let available = check(&queued.checks, "detections-available").ok_or("no availability")?;
    assert_eq!((available.status, available.message.as_str()), (CheckStatus::Skip, "Skipped in a queued test run: availability is only counted by the synchronous Test connection."));
    assert_eq!(queued.counts, None);
    assert_eq!(api.requests().len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_test_says_which_read_is_refused_and_what_to_grant() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let mut tenant = Tenant::new(&account);
    tenant.refused.insert(
        "legacySearchDetections",
        google_error(403, "PERMISSION_DENIED", "denied", None),
    );
    tenant.refused.insert(
        "countAllCuratedRuleSetDetections",
        google_error(404, "NOT_FOUND", "no curated rules", None),
    );
    tenant.view_body = Some(json!([{ "progress": 0.2 }]).to_string());
    let api = tenant.serve();
    let tested = test(&api, &settings(&account, true), false).await;
    assert_eq!(
        statuses(&tested.checks),
        vec![
            ("authentication".to_owned(), CheckStatus::Pass),
            ("rule-detections-read".to_owned(), CheckStatus::Fail),
            ("curated-detections-read".to_owned(), CheckStatus::Warn),
            ("alerts-view-read".to_owned(), CheckStatus::Warn),
            ("detections-available".to_owned(), CheckStatus::Skip),
        ]
    );
    let rules = &tested.checks[1];
    assert!(rules
        .message
        .starts_with("Google SecOps detections search failed (HTTP 403): "));
    assert_eq!(rules.remediation.as_deref(), Some("Grant roles/chronicle.viewer on the instance to the service account (it includes chronicle.legacies.legacySearchDetections, legacySearchCuratedDetections and chronicle.curatedRuleSetCategories.countAllCuratedRuleSetDetections), and confirm the instance resource name and region."));
    assert_eq!(tested.checks[2].message, "Curated rule detections are not readable on this tenant (HTTP 404). Polling continues with rule detections and the alerts view.");
    assert_eq!(tested.checks[3].message, "The alerts view answered but the stream ended without confirming it was complete. Reads work; a complete read is not confirmed.");
    assert_eq!(
        tested.checks[4].message,
        "Skipped because a read check failed; fix that first and test again."
    );

    // A key Google refuses skips every read.
    let other = ServiceAccount::new()?;
    let mut refused = settings(&account, true);
    refused
        .secrets
        .insert("serviceAccountJson".to_owned(), json!(other.json));
    let api = Tenant::new(&account).serve();
    let tested = test(&api, &refused, false).await;
    assert_eq!(
        statuses(&tested.checks),
        vec![
            ("authentication".to_owned(), CheckStatus::Fail),
            ("detections-available".to_owned(), CheckStatus::Skip)
        ]
    );
    assert!(tested.checks[0]
        .message
        .starts_with("Google token exchange failed (HTTP 400): "));
    assert_eq!(
        tested.checks[1].message,
        "Skipped because authentication failed."
    );
    assert_eq!(api.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn settings_that_cannot_work_are_refused_before_anything_is_asked() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let api = Tenant::new(&account).serve();
    let secops = connector(Provider::GoogleSecOps, api.clone());
    let with = |config: Value, key: Value| {
        let mut changed = settings(&account, true);
        changed.config = config.as_object().cloned().unwrap_or_default();
        changed.secrets = json!({ "serviceAccountJson": key })
            .as_object()
            .cloned()
            .unwrap_or_default();
        changed
    };
    let key = json!(account.json);
    let instance = |location: &str| format!("projects/p/locations/{location}/instances/i");
    for (config, key, said) in [
        (json!({}), key.clone(), "Region is required."),
        (json!({ "region": "us-central1", "instanceResourceName": instance("us") }), key.clone(), "Region must be a Google SecOps regional prefix like 'us' or 'europe'."),
        (json!({ "region": "US", "instanceResourceName": instance("us") }), key.clone(), "Region must be a Google SecOps regional prefix like 'us' or 'europe'."),
        (json!({ "region": "us" }), key.clone(), "Instance resource name is required."),
        (json!({ "region": "us", "instanceResourceName": "projects/p/instances/i" }), key.clone(), "Instance resource name must look like projects/{project}/locations/{location}/instances/{instance}."),
        (json!({ "region": "us", "instanceResourceName": "projects/p/locations/us/instances/i?x=1" }), key.clone(), "Instance resource name must look like projects/{project}/locations/{location}/instances/{instance}."),
        (json!({ "region": "us", "instanceResourceName": "projects/p q/locations/us/instances/i" }), key.clone(), "Instance resource name must look like projects/{project}/locations/{location}/instances/{instance}."),
        (json!({ "region": "us", "instanceResourceName": instance("europe") }), key.clone(), "Region must match the locations segment of the instance resource name."),
        (json!({ "region": "us", "instanceResourceName": instance("us") }), json!(""), "Service account JSON is required."),
        (json!({ "region": "us", "instanceResourceName": instance("us") }), json!("{"), "Service account JSON is not valid JSON."),
        (json!({ "region": "us", "instanceResourceName": instance("us") }), json!({ "client_email": "a@b" }), "Service account JSON must be the key file's JSON text."),
        // The key's slot holding no text is said before anything else.
        (json!({}), json!(5), "Service account JSON must be the key file's JSON text."),
    ] {
        let refused = secops.validate_settings(&with(config.clone(), key.clone())).err().map(|error| error.to_string());
        assert_eq!(refused.as_deref(), Some(said), "{config}");
        let tested = test(&api, &with(config, key), false).await;
        assert_eq!(tested.checks[0].message, said);
        assert_eq!(tested.checks[0].remediation.as_deref(), Some("Correct the highlighted setting and test again. Nothing was contacted."));
        assert_eq!(tested.checks[1].message, "Skipped because the configuration is not usable.");
    }
    assert!(api.requests().is_empty());
    // eu and europe are one place, and what is typed around a setting is not part of it.
    for (region, location) in [("europe", "eu"), ("eu", "europe")] {
        let accepted = with(
            json!({ "region": format!(" {region} "), "instanceResourceName": instance(location) }),
            json!(format!("\n{}\n", account.json)),
        );
        assert!(secops.validate_settings(&accepted).is_ok(), "{region}");
    }
    // An instance's name goes into the address part by part, encoded as Node encoded it.
    let encoded = with(
        json!({ "region": "us", "instanceResourceName": "projects/a+b/locations/us/instances/i=1" }),
        json!(account.json),
    );
    let read = secops
        .fetch_events(&encoded, polled(), &options(FetchPurpose::Poll))
        .await;
    assert!(read.is_err());
    let asked = api.requests();
    assert!(asked[1].url.starts_with("https://us-chronicle.googleapis.com/v1alpha/projects/a%2Bb/locations/us/instances/i%3D1/legacy:legacySearchDetections?"), "{}", asked[1].url);
    Ok(())
}

#[test]
fn every_pass_s_budget_is_declared_together_with_a_four_minute_clock() {
    let budget = connector(
        Provider::GoogleSecOps,
        FakeApi::new(|_, _| Err(timed_out())),
    )
    .fetch_budget();
    assert_eq!(budget.max_requests, Some(20 + 200 + 16));
    assert_eq!(budget.max_events, Some((20 + 200) * 1000 + 16 * 1000));
    assert_eq!(budget.max_duration, Some(StdDuration::from_secs(240)));
}

#[tokio::test]
async fn enterprise_ioc_matches_sends_query_retries_401_and_handles_empty_and_bad_bodies() -> Outcome
{
    let account = Arc::new(ServiceAccount::new()?);
    let calls = Mutex::new(0usize);
    let api = FakeApi::new({
        let account = Arc::clone(&account);
        move |request, _| {
            if request.url == TOKEN_URI {
                let Some(_) = account.claims(request) else {
                    return Ok(answer(400, &json!({ "error": "invalid_grant" })));
                };
                return Ok(answer(
                    200,
                    &json!({ "access_token": ACCESS_TOKEN, "expires_in": 3600 }),
                ));
            }
            let mut n = calls.lock();
            *n += 1;
            assert_eq!(
                path_of(request),
                format!("{INSTANCE_PATH}/legacy:legacySearchEnterpriseWideIoCs")
            );
            assert_eq!(
                query_of(request, "maxMatchesToReturn").as_deref(),
                Some("10000")
            );
            assert_eq!(
                query_of(request, "addMandiantAttributes").as_deref(),
                Some("true")
            );
            Ok(match *n {
                1 => google_error(401, "UNAUTHENTICATED", "expired", None),
                2 => answer(
                    200,
                    &json!({
                        "matches": [{ "artifactIndicator": { "domain": "c2.example" } }],
                        "moreDataAvailable": true,
                    }),
                ),
                3 => HttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body_text: String::new(),
                    body_json: None,
                },
                _ => HttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body_text: "<html>oops</html>".to_string(),
                    body_json: None,
                },
            })
        }
    });
    let transport: Arc<dyn ou_security_connectors::ConnectorTransport> = api.clone();
    let cfg = settings(&account, true);
    let result = ou_security_connectors::google_secops::search_enterprise_ioc_matches(
        &cfg,
        polled(),
        10_000,
        &transport,
    )
    .await?;
    assert_eq!(result.matches.len(), 1);
    assert!(result.more_data_available);

    // Empty body parses as zero matches.
    let empty = ou_security_connectors::google_secops::search_enterprise_ioc_matches(
        &cfg,
        polled(),
        10_000,
        &transport,
    )
    .await?;
    assert!(empty.matches.is_empty());
    assert!(!empty.more_data_available);

    // Non-JSON body returns a clear error.
    let bad = ou_security_connectors::google_secops::search_enterprise_ioc_matches(
        &cfg,
        polled(),
        10_000,
        &transport,
    )
    .await;
    assert!(bad.err().is_some_and(|e| e
        .message()
        .contains("IOC matches search returned a non-JSON body")));
    Ok(())
}
