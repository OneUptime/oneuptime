//! Google Workspace against a fake of its Reports API, held to Node's suites
//! (`GoogleWorkspaceConnector.test.ts`, `GoogleWorkspaceClient.test.ts`).

mod google_account;

use chrono::{DateTime, Duration, Utc};
use google_account::{ServiceAccount, ACCOUNT, TOKEN_URI};
use ou_security_connectors::testing::{answer, field_of, path_of, query_of, FakeApi};
use ou_security_connectors::{
    connector, iso, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSettings, FetchOptions,
    FetchPurpose, FetchResult, FetchWindow, HttpRequest, HttpResponse, Provider, TestOptions,
    TestResult,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ADMIN: &str = "admin@example.com";
const ACCESS_TOKEN: &str = "ya29.a0AfB_byFakeWorkspaceAccessToken";
const AUDIT: &str = "https://www.googleapis.com/auth/admin.reports.audit.readonly";
const GROUPS: &str = "https://www.googleapis.com/auth/admin.directory.group.member.readonly";
const APPLICATIONS: &str = "/admin/reports/v1/activity/users/all/applications/";

/// A Google Workspace: what each application's log holds, and what is refused.
struct Workspace {
    account: Arc<ServiceAccount>,
    logs: HashMap<&'static str, Vec<Value>>,
    page_size: usize,
    /// The scopes the domain-wide delegation has.
    delegated: Vec<&'static str>,
    admin: &'static str,
    /// What an application's log is refused with; from before a time alone, when it names one.
    refused: HashMap<&'static str, (HttpResponse, Option<DateTime<Utc>>)>,
}

impl Workspace {
    fn new(account: &Arc<ServiceAccount>) -> Self {
        Self {
            account: Arc::clone(account),
            logs: HashMap::new(),
            page_size: 1000,
            delegated: vec![AUDIT, GROUPS],
            admin: ADMIN,
            refused: HashMap::new(),
        }
    }

    fn serve(self) -> Arc<FakeApi> {
        FakeApi::new(move |request, _| Ok(self.answer(request)))
    }

    fn answer(&self, request: &HttpRequest) -> HttpResponse {
        if request.url == TOKEN_URI {
            return self.token(request);
        }
        if request.header_value("Authorization") != Some(&format!("Bearer {ACCESS_TOKEN}")) {
            return google_error(401, "UNAUTHENTICATED", "Invalid Credentials", "authError");
        }
        let path = path_of(request);
        let Some(application) = path.strip_prefix(APPLICATIONS) else {
            return answer(404, &json!("not found"));
        };
        let time = |name: &str| {
            let text = query_of(request, name)?;
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|at| at.to_utc())
        };
        let (start, end) = (time("startTime"), time("endTime"));
        match self.refused.get(application) {
            Some((refusal, None)) => return refusal.clone(),
            Some((refusal, before)) if start < *before => return refusal.clone(),
            _ => {}
        }
        let event = query_of(request, "eventName");
        let mut found: Vec<&Value> = self
            .logs
            .get(application)
            .into_iter()
            .flatten()
            .filter(|activity| {
                let at = time_of(activity);
                at >= start
                    && at <= end
                    && event.as_deref().is_none_or(|event| {
                        activity["events"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|said| said["name"] == event)
                    })
            })
            .collect();
        found.sort_by_key(|activity| std::cmp::Reverse(time_of(activity)));
        let number =
            |name: &str| query_of(request, name).and_then(|text| text.parse::<usize>().ok());
        let size = number("maxResults").unwrap_or(1000).min(self.page_size);
        let from = number("pageToken").unwrap_or(0);
        let mut body = json!({ "kind": "admin#reports#activities" });
        let page: Vec<&Value> = found.iter().skip(from).take(size).copied().collect();
        if !page.is_empty() {
            body["items"] = json!(page);
        }
        if from + size < found.len() {
            body["nextPageToken"] = (from + size).to_string().into();
        }
        answer(200, &body)
    }

    fn token(&self, request: &HttpRequest) -> HttpResponse {
        let refuse = |status: u16, error: &str, why: &str| {
            answer(status, &json!({ "error": error, "error_description": why }))
        };
        let Some(claims) = self.account.claims(request) else {
            return refuse(400, "invalid_grant", "Invalid JWT Signature.");
        };
        if !self.delegated.iter().any(|scope| claims["scope"] == *scope) {
            return refuse(401, "unauthorized_client", "Client is unauthorized to retrieve access tokens using this method, or client not authorized for any of the scopes requested.");
        }
        if claims["sub"] != self.admin {
            return refuse(400, "invalid_grant", "Invalid email or User ID");
        }
        answer(
            200,
            &json!({ "access_token": ACCESS_TOKEN, "expires_in": 3599, "token_type": "Bearer" }),
        )
    }
}

fn time_of(activity: &Value) -> Option<DateTime<Utc>> {
    let text = activity["id"]["time"].as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.to_utc())
}

fn google_error(code: u16, status: &str, message: &str, reason: &str) -> HttpResponse {
    answer(
        code,
        &json!({ "error": {
        "code": code, "message": message, "status": status,
        "errors": [{ "message": message, "domain": "global", "reason": reason }]
    } }),
    )
}

fn activity(application: &str, event: &str, id: i64, at: DateTime<Utc>) -> Value {
    json!({
        "id": { "time": iso(at), "uniqueQualifier": id.to_string(), "applicationName": application },
        "actor": { "email": "alice@example.com" }, "ipAddress": "203.0.113.7",
        "events": [{ "type": "login", "name": event, "parameters": [{ "name": "doc_title", "value": "Budget" }] }]
    })
}

fn settings(config: Value, key: &str) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::GoogleWorkspace,
        config: members(config),
        secrets: members(json!({ "serviceAccountJson": key })),
        alerting_only: false,
        blocking: None,
    }
}

fn polled() -> FetchWindow {
    let end = DateTime::parse_from_rfc3339("2026-11-02T13:03:00Z")
        .map(|at| at.to_utc())
        .unwrap_or_default();
    FetchWindow {
        start: end - Duration::minutes(10),
        end,
    }
}

async fn fetch(
    api: &Arc<FakeApi>,
    account: &ServiceAccount,
    reads_drive: bool,
    window: FetchWindow,
    limits: Option<(u64, usize)>,
) -> Outcome<Result<FetchResult, ConnectorError>> {
    let workspace = connector(Provider::GoogleWorkspace, api.clone())?;
    let budget = workspace.fetch_budget();
    let (requests, events) = limits.unwrap_or((
        budget.max_requests.unwrap_or(0),
        budget.max_events.unwrap_or(0),
    ));
    let options = FetchOptions {
        max_requests: requests,
        max_events: events,
        request_timeout: StdDuration::from_secs(5),
        sample_limit: 3,
        purpose: FetchPurpose::Poll,
        max_duration: budget.max_duration,
        poll_interval_in_minutes: 5,
    };
    let settings = settings(
        json!({ "adminEmail": ADMIN, "includeDrive": reads_drive }),
        &account.json,
    );
    Ok(workspace.fetch_events(&settings, window, &options).await)
}

async fn test(
    api: &Arc<FakeApi>,
    config: Value,
    key: &str,
    is_queued: bool,
) -> Outcome<TestResult> {
    let options = TestOptions {
        request_timeout: StdDuration::from_secs(5),
        skip_availability: is_queued,
    };
    Ok(connector(Provider::GoogleWorkspace, api.clone())?
        .test_connection(&settings(config, key), &options)
        .await)
}

fn check<'a>(checks: &'a [ConnectorCheck], key: &str) -> Result<&'a ConnectorCheck, String> {
    checks
        .iter()
        .find(|check| check.key == key)
        .ok_or_else(|| format!("no {key} in {checks:?}"))
}

/// The applications whose logs were asked for, in order.
fn listed(api: &FakeApi) -> Vec<String> {
    api.requests()
        .iter()
        .filter_map(|request| {
            path_of(request)
                .strip_prefix(APPLICATIONS)
                .map(str::to_string)
        })
        .collect()
}

#[tokio::test]
async fn each_log_is_read_as_the_administrator_with_a_token_for_the_audit_logs_alone() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let at = |minutes: i64| window.start + Duration::minutes(minutes);
    let mut workspace = Workspace::new(&account);
    workspace.logs = HashMap::from([
        ("admin", vec![activity("admin", "CREATE_USER", 1, at(1))]),
        (
            "login",
            vec![
                activity("login", "login_success", 2, at(2)),
                activity("login", "login_failure", 3, at(3)),
                activity("login", "logout", 4, at(4)),
            ],
        ),
        ("token", vec![activity("token", "authorize", 5, at(5))]),
        ("saml", vec![activity("saml", "login_success", 6, at(6))]),
        (
            "user_accounts",
            vec![
                activity("user_accounts", "password_change", 7, at(7)),
                json!({ "kind": "odd" }),
            ],
        ),
    ]);
    workspace.page_size = 1;
    let api = workspace.serve();
    let read = fetch(&api, &account, false, window, None).await??;
    assert!(read.complete, "{:?}", read.warnings);
    assert_eq!(read.resume_after, None);
    let ids: Vec<&str> = read
        .events
        .iter()
        .map(|event| event.event_uid.split(':').nth(2).unwrap_or_default())
        .collect();
    // Newest first in each log; a sign-out is read and not kept.
    assert_eq!(ids, ["1", "3", "2", "5", "6", "7"]);
    assert_eq!((read.fetched_count, read.samples.len()), (6, 3));
    assert_eq!(
        listed(&api),
        [
            "admin",
            "login",
            "login",
            "login",
            "token",
            "saml",
            "user_accounts"
        ]
    );
    let details = read.details.unwrap_or_default();
    assert_eq!(
        details["activitiesRead"],
        json!({ "admin": 1, "login": 3, "token": 1, "saml": 1, "user_accounts": 1 })
    );

    let requests = api.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.url == TOKEN_URI)
            .count(),
        1
    );
    assert_eq!(
        field_of(&requests[0], "grant_type").as_deref(),
        Some("urn:ietf:params:oauth:grant-type:jwt-bearer")
    );
    let claims = account
        .claims(&requests[0])
        .ok_or("not signed by the account")?;
    assert_eq!(
        (
            &claims["iss"],
            &claims["sub"],
            &claims["scope"],
            &claims["aud"]
        ),
        (
            &json!(ACCOUNT),
            &json!(ADMIN),
            &json!(AUDIT),
            &json!(TOKEN_URI)
        )
    );
    let asked = &requests[1];
    assert!(asked.url.starts_with("https://admin.googleapis.com/"));
    assert_eq!(query_of(asked, "startTime"), Some(iso(window.start)));
    assert_eq!(query_of(asked, "endTime"), Some(iso(window.end)));
    // Accounts' settings are late: they are read from an hour before the cursor, five minutes in.
    let accounts = requests
        .last()
        .and_then(|request| query_of(request, "startTime"));
    assert_eq!(accounts, Some(iso(window.start - Duration::minutes(55))));
    Ok(())
}

#[tokio::test]
async fn drive_is_read_an_event_at_a_time_and_not_having_it_stops_nothing() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let at = window.start + Duration::minutes(1);
    let mut both = activity("drive", "change_document_visibility", 1, at);
    if let Some(events) = both["events"].as_array_mut() {
        events
            .push(json!({ "type": "acl_change", "name": "change_user_access", "parameters": [] }));
    }
    let with_drive = |refusal: Option<HttpResponse>| {
        let mut workspace = Workspace::new(&account);
        workspace.logs = HashMap::from([
            ("admin", vec![activity("admin", "CREATE_USER", 9, at)]),
            (
                "drive",
                vec![
                    both.clone(),
                    activity("drive", "download", 2, at),
                    activity("drive", "view", 3, at),
                ],
            ),
        ]);
        if let Some(refusal) = refusal {
            workspace.refused.insert("drive", (refusal, None));
        }
        workspace.serve()
    };
    let api = with_drive(None);
    let read = fetch(&api, &account, true, window, None).await??;
    // One activity that says two things comes back of two listings, and is kept once.
    assert_eq!(read.events.len(), 4);
    let events: Vec<String> = api
        .requests()
        .iter()
        .filter(|request| path_of(request).ends_with("/drive"))
        .filter_map(|request| query_of(request, "eventName"))
        .collect();
    assert_eq!(events.len(), 5);
    assert!(
        !events.contains(&"view".to_string()) && events.contains(&"download".to_string()),
        "{events:?}"
    );

    let refused = google_error(
        403,
        "PERMISSION_DENIED",
        "Access denied. You are not authorized to read activity records.",
        "authError",
    );
    let read = fetch(&with_drive(Some(refused)), &account, true, window, None).await??;
    assert!(read.complete);
    assert_eq!(read.events.len(), 1);
    assert_eq!(check(&read.checks, "read-drive")?.status, CheckStatus::Warn);
    assert!(
        read.warnings
            .concat()
            .starts_with("Drive activity was not read:"),
        "{:?}",
        read.warnings
    );

    // Google failing on its own side is worth reading the window again for.
    let broken = google_error(
        503,
        "UNAVAILABLE",
        "The service is currently unavailable.",
        "backendError",
    );
    let failed = fetch(&with_drive(Some(broken)), &account, true, window, None)
        .await?
        .err()
        .ok_or("Drive broke and nothing failed")?;
    let checks: Vec<(&str, CheckStatus)> = failed
        .checks()
        .iter()
        .map(|check| (check.key.as_str(), check.status))
        .collect();
    assert_eq!(
        checks,
        [
            ("read-audit-logs", CheckStatus::Pass),
            ("read-drive", CheckStatus::Fail)
        ]
    );
    assert_eq!(
        failed.summary().map(|summary| summary.fetched_count),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn a_log_that_is_refused_fails_the_read_and_one_too_long_leaves_the_window_unread() -> Outcome
{
    let account = Arc::new(ServiceAccount::new()?);
    let window = polled();
    let at = |seconds: i64| window.start + Duration::seconds(seconds);
    let mut workspace = Workspace::new(&account);
    workspace
        .logs
        .insert("admin", vec![activity("admin", "CREATE_USER", 1, at(1))]);
    workspace.refused.insert(
        "login",
        (
            google_error(403, "PERMISSION_DENIED", "Access denied.", "authError"),
            None,
        ),
    );
    let failed = fetch(&workspace.serve(), &account, false, window, None)
        .await?
        .err()
        .ok_or("a refused log was read")?;
    assert_eq!(failed.status(), Some(403));
    let summary = failed.summary().ok_or("what was read before is not said")?;
    assert_eq!((summary.fetched_count, summary.request_count), (1, 3));
    assert_eq!(
        check(failed.checks(), "read-audit-logs")?.status,
        CheckStatus::Fail
    );

    let mut workspace = Workspace::new(&account);
    workspace.logs.insert(
        "login",
        (0..30)
            .map(|id| activity("login", "login_success", id, at(id)))
            .collect(),
    );
    workspace.page_size = 2;
    let read = fetch(&workspace.serve(), &account, false, window, None).await??;
    // Ten pages of sign-ins, and no more.
    assert_eq!(read.events.len(), 20);
    assert_eq!((read.complete, read.resume_after), (false, None));
    assert!(
        read.warnings.concat().contains("sign-in activity")
            && read
                .warnings
                .concat()
                .contains("cannot name a point to resume from"),
        "{:?}",
        read.warnings
    );
    assert_eq!(
        check(&read.checks, "read-audit-logs")?.status,
        CheckStatus::Warn
    );
    Ok(())
}

#[tokio::test]
async fn the_poll_of_a_sixth_hour_reads_the_tokens_google_made_readable_late() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let end = DateTime::parse_from_rfc3339("2026-11-02T12:03:00Z")?.to_utc();
    let window = FetchWindow {
        start: end - Duration::minutes(10),
        end,
    };
    let late = |refusal: Option<HttpResponse>| {
        let mut workspace = Workspace::new(&account);
        workspace.logs = HashMap::from([
            (
                "token",
                vec![
                    activity("token", "authorize", 1, end - Duration::minutes(2)),
                    activity("token", "authorize", 2, end - Duration::hours(9)),
                ],
            ),
            (
                "login",
                vec![activity(
                    "login",
                    "login_success",
                    3,
                    end - Duration::hours(9),
                )],
            ),
        ]);
        if let Some(refusal) = refusal {
            workspace
                .refused
                .insert("token", (refusal, Some(window.start)));
        }
        workspace.serve()
    };
    let read = fetch(&late(None), &account, false, window, None).await??;
    let ids: Vec<&str> = read
        .events
        .iter()
        .map(|event| event.event_uid.split(':').nth(2).unwrap_or_default())
        .collect();
    assert_eq!(ids, ["1", "2"]);
    assert!(read.complete);
    let details = read.details.clone().unwrap_or_default();
    assert_eq!(
        details["lateSweep"],
        json!({
            "from": iso(end - Duration::minutes(5) - Duration::hours(24)), "to": iso(window.start), "activitiesRead": 1
        })
    );
    assert_eq!(
        check(&read.checks, "read-late-activity")?.status,
        CheckStatus::Pass
    );

    // The window was read whatever becomes of the day before it.
    let refused = google_error(
        503,
        "UNAVAILABLE",
        "The service is currently unavailable.",
        "backendError",
    );
    let read = fetch(&late(Some(refused)), &account, false, window, None).await??;
    assert!(read.complete);
    assert_eq!(read.events.len(), 1);
    assert_eq!(
        check(&read.checks, "read-late-activity")?.status,
        CheckStatus::Warn
    );
    Ok(())
}

#[tokio::test]
async fn a_test_passes_each_check_and_counts_the_last_day() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let lately = Utc::now() - Duration::hours(1);
    let mut workspace = Workspace::new(&account);
    workspace.logs = HashMap::from([
        (
            "login",
            vec![
                activity("login", "login_success", 1, lately),
                activity("login", "login_failure", 2, lately),
            ],
        ),
        ("admin", vec![activity("admin", "CREATE_USER", 3, lately)]),
    ]);
    let api = workspace.serve();
    let config = json!({ "adminEmail": ADMIN, "includeDrive": true });
    let tested = test(&api, config.clone(), &account.json, false).await?;
    let checks: Vec<(&str, CheckStatus)> = tested
        .checks
        .iter()
        .map(|check| (check.key.as_str(), check.status))
        .collect();
    let keys = [
        "authentication",
        "read-audit-logs",
        "read-drive",
        "read-groups",
        "detections-available",
    ];
    assert_eq!(checks, keys.map(|key| (key, CheckStatus::Pass)));
    assert_eq!(
        check(&tested.checks, "authentication")?.message,
        format!("Google let the service account {ACCOUNT} act as {ADMIN} to read the audit logs.")
    );
    let available = check(&tested.checks, "detections-available")?;
    assert_eq!(
        available.message,
        "2 sign-in activities and 1 admin change in the last 24 hours."
    );
    assert_eq!(
        available.details,
        Some(json!({ "signInsLast24h": "2", "adminChangesLast24h": "1" }))
    );
    assert_eq!(tested.samples.map(|samples| samples.len()), Some(2));
    // The groups' scope is asked for on its own, and no group is read.
    let scopes: Vec<Value> = api
        .requests()
        .iter()
        .filter_map(|request| account.claims(request))
        .map(|claims| claims["scope"].clone())
        .collect();
    assert_eq!(scopes, [json!(AUDIT), json!(GROUPS)]);

    let mut plain = Workspace::new(&account);
    plain.delegated = vec![AUDIT];
    let api = plain.serve();
    let tested = test(&api, json!({ "adminEmail": ADMIN }), &account.json, false).await?;
    let groups = check(&tested.checks, "read-groups")?;
    assert_eq!(groups.status, CheckStatus::Warn);
    assert!(
        groups.message.contains(GROUPS)
            && groups
                .remediation
                .as_deref()
                .unwrap_or_default()
                .contains("Manage domain-wide delegation")
    );
    let available = check(&tested.checks, "detections-available")?;
    assert_eq!(available.status, CheckStatus::Warn);
    assert!(available
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("a different, unused Google Workspace"));

    let api = Workspace::new(&account).serve();
    let tested = test(&api, json!({ "adminEmail": ADMIN }), &account.json, true).await?;
    assert_eq!(
        check(&tested.checks, "detections-available")?.status,
        CheckStatus::Skip
    );
    let sizes: Vec<Option<String>> = api
        .requests()
        .iter()
        .filter(|request| request.url != TOKEN_URI)
        .map(|request| query_of(request, "maxResults"))
        .collect();
    assert_eq!(sizes, [Some("1".to_string()), Some("1".to_string())]);
    Ok(())
}

#[tokio::test]
async fn a_test_names_what_google_refused_and_where_to_set_it_and_never_the_key() -> Outcome {
    use CheckStatus::{Fail, Pass, Skip};
    let account = Arc::new(ServiceAccount::new()?);
    let mut undelegated = Workspace::new(&account);
    undelegated.delegated = Vec::new();
    let mut stranger = Workspace::new(&account);
    stranger.admin = "someone@else.example";
    let refusing = |refusal: HttpResponse| {
        let mut workspace = Workspace::new(&account);
        workspace.refused.insert("login", (refusal, None));
        workspace
    };
    for (workspace, failed, says, remedy) in [
        (
            undelegated,
            "authentication",
            "unauthorized_client",
            "domain-wide delegation",
        ),
        (
            stranger,
            "authentication",
            "Invalid email or User ID",
            "administrator",
        ),
        (
            refusing(google_error(
                403,
                "PERMISSION_DENIED",
                "Access denied. You are not authorized to read activity records.",
                "authError",
            )),
            "read-audit-logs",
            "Access denied",
            "Reports",
        ),
        (
            refusing(google_error(
                403,
                "PERMISSION_DENIED",
                "Admin SDK API has not been used in project 1 before or it is disabled.",
                "accessNotConfigured",
            )),
            "read-audit-logs",
            "has not been used",
            "Admin SDK",
        ),
    ] {
        let tested = test(
            &workspace.serve(),
            json!({ "adminEmail": ADMIN }),
            &account.json,
            false,
        )
        .await?;
        let found = check(&tested.checks, failed)?;
        assert_eq!(found.status, Fail, "{says}");
        assert!(found.message.contains(says), "{}", found.message);
        let remediation = found.remediation.as_deref().unwrap_or_default();
        assert!(remediation.contains(remedy), "{remediation}");
        assert_eq!(check(&tested.checks, "detections-available")?.status, Skip);
        let groups = if failed == "authentication" {
            Skip
        } else {
            Pass
        };
        assert_eq!(
            check(&tested.checks, "read-groups")?.status,
            groups,
            "{says}"
        );
    }

    let (key, seen) = (
        account.private_key.clone(),
        Arc::new(Mutex::new(String::new())),
    );
    let echoed = Arc::clone(&seen);
    let api = FakeApi::new(move |request, _| {
        let assertion = field_of(request, "assertion").unwrap_or_default();
        *echoed.lock() = assertion.clone();
        Ok(answer(
            400,
            &json!({ "error": "invalid_request", "error_description": format!("bad {assertion} made with {key}") }),
        ))
    });
    let printed = format!(
        "{:?}",
        test(&api, json!({ "adminEmail": ADMIN }), &account.json, false).await?
    );
    assert!(printed.contains("invalid_request"), "{printed}");
    let body = account.private_key.lines().nth(1).unwrap_or_default();
    assert!(
        !printed.contains(seen.lock().as_str()) && !printed.contains(body),
        "{printed}"
    );
    Ok(())
}

#[tokio::test]
async fn settings_that_cannot_work_are_refused_before_anything_is_asked() -> Outcome {
    let account = Arc::new(ServiceAccount::new()?);
    let api = Workspace::new(&account).serve();
    let workspace = connector(Provider::GoogleWorkspace, api.clone())?;
    for (admin, key, says) in [
        (
            "",
            account.json.as_str(),
            "must be the email address of a Google Workspace administrator",
        ),
        (
            "admin",
            &account.json,
            "must be the email address of a Google Workspace administrator",
        ),
        (
            "admin@example",
            &account.json,
            "must be the email address of a Google Workspace administrator",
        ),
        (
            "a b@example.com",
            &account.json,
            "must be the email address of a Google Workspace administrator",
        ),
        (ADMIN, "", "is required."),
        (
            ADMIN,
            "{}",
            "Service account JSON must contain client_email and private_key",
        ),
    ] {
        let config = json!({ "adminEmail": admin });
        let refused = workspace
            .validate_settings(&settings(config.clone(), key))
            .err()
            .ok_or(says)?;
        assert!(refused.message().contains(says), "{refused}");
        let tested = test(&api, config, key, false).await?;
        assert_eq!(tested.checks[0].status, CheckStatus::Fail);
        assert!(tested.checks[1..]
            .iter()
            .all(|check| check.status == CheckStatus::Skip));
    }
    assert!(api.requests().is_empty());
    Ok(())
}
