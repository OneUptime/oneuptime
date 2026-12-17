//! Microsoft's connectors against fake Microsoft APIs, held to Node's suites
//! (`MicrosoftDefenderXdr*.test.ts`, `MicrosoftSentinel*.test.ts`, `MicrosoftEntraId*.test.ts`):
//! how they sign in, what they ask, and what they say when Microsoft refuses.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as Span, Utc};
use ou_security_connectors::testing::{
    answer, field_of, json_of, path_of, query_of, timed_out, with_header, FakeApi,
};
use ou_security_connectors::{
    connector, iso, CheckStatus, ConnectorError, ConnectorSettings, FetchOptions, FetchPurpose,
    FetchResult, FetchWindow, HttpRequest, HttpResponse, Provider, TestOptions, TransportError,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Answer = Result<HttpResponse, TransportError>;

const TENANT: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";
const CLIENT_ID: &str = "c44b4083-3bb0-49c1-b47d-974e53cbdf3c";
const SECRET: &str = "Zq3~T8kLmN5pR7sU2wXyA4bC6dE9fGhJ";
const GRAPH: &str = "https://graph.microsoft.com";
const TOKEN_PATH: &str = "/72f988bf-86f1-41af-91ab-2d7cd011db47/oauth2/v2.0/token";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(provider: Provider, changes: Value) -> ConnectorSettings {
    let mut config = object(json!({ "tenantId": TENANT, "clientId": CLIENT_ID }));
    if provider == Provider::MicrosoftSentinel {
        config.extend(object(json!({
            "subscriptionId": "11111111-2222-3333-4444-555555555555",
            "resourceGroup": "security-rg", "workspaceName": "sentinel-ws"
        })));
    }
    config.extend(object(changes));
    ConnectorSettings {
        provider,
        config,
        secrets: object(json!({ "clientSecret": SECRET })),
        alerting_only: true,
        blocking: None,
    }
}

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_789_207_200, 0).unwrap_or_default()
}

fn window() -> FetchWindow {
    FetchWindow {
        start: start(),
        end: start() + Span::days(1),
    }
}

fn options(max_requests: u64, max_events: usize) -> FetchOptions {
    FetchOptions {
        max_requests,
        max_events,
        request_timeout: Duration::from_secs(5),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    }
}

/// A token of the app's with `roles`, as Microsoft signs one.
fn token(roles: &[&str]) -> String {
    let claims = URL_SAFE_NO_PAD.encode(json!({ "roles": roles }).to_string());
    format!("eyJhbGciOiJSUzI1NiJ9.{claims}.signature")
}

/// Microsoft, which signs the app in and answers the rest with `api`.
fn microsoft(api: impl Fn(&HttpRequest, usize) -> Answer + Send + Sync + 'static) -> Arc<FakeApi> {
    FakeApi::new(move |request, before| {
        if path_of(request) == TOKEN_PATH {
            let token = token(&["Ti.ReadWrite.All"]);
            return Ok(answer(
                200,
                &json!({ "access_token": token, "expires_in": 3599 }),
            ));
        }
        api(request, before)
    })
}

async fn fetch(
    api: &Arc<FakeApi>,
    settings: &ConnectorSettings,
    options: FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    connector(settings.provider, api.clone())?
        .fetch_events(settings, window(), &options)
        .await
}

/// A connection's checks: each one's key, how it came out, and what it said with what to do.
async fn checks(
    api: &Arc<FakeApi>,
    settings: &ConnectorSettings,
) -> TestResult<Vec<(String, CheckStatus, String)>> {
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    let tested = connector(settings.provider, api.clone())?
        .test_connection(settings, &options)
        .await;
    Ok(tested
        .checks
        .into_iter()
        .map(|check| {
            let said = format!(
                "{} {}",
                check.message,
                check.remediation.unwrap_or_default()
            );
            (check.key, check.status, said)
        })
        .collect())
}

fn statuses(checks: &[(String, CheckStatus, String)]) -> Vec<(&str, CheckStatus)> {
    checks
        .iter()
        .map(|(key, status, _)| (key.as_str(), *status))
        .collect()
}

fn asked(api: &FakeApi, path: &str) -> Vec<HttpRequest> {
    api.requests()
        .into_iter()
        .filter(|request| path_of(request) == path)
        .collect()
}

// ---- Defender XDR ------------------------------------------------------------------------------

const ALERTS: &str = "/v1.0/security/alerts_v2";

fn alert(id: usize) -> Value {
    json!({
        "@odata.type": "#microsoft.graph.security.alert",
        "id": format!("alert-{id}"), "title": format!("Alert {id}"), "severity": "high",
        "createdDateTime": iso(start() + Span::minutes(id as i64)),
        "firstActivityDateTime": iso(start() - Span::hours(1))
    })
}

/// Pages of two alerts, each with a link to the next, for as long as it is asked.
fn endless_alerts(_: &HttpRequest, before: usize) -> Answer {
    let next = format!("{GRAPH}{ALERTS}?$skiptoken=p{before}");
    let page = [alert(2 * before), alert(2 * before + 1)];
    Ok(answer(
        200,
        &json!({ "value": page, "@odata.nextLink": next }),
    ))
}

#[tokio::test]
async fn defender_s_alerts_of_a_window_are_read_page_after_page() -> TestResult {
    let api = microsoft(|_, before| {
        Ok(if before == 0 {
            let next = format!("{GRAPH}{ALERTS}?$skiptoken=p1");
            answer(
                200,
                &json!({ "value": [alert(1), { "note": "no alert" }], "@odata.nextLink": next }),
            )
        } else {
            answer(200, &json!({ "value": [alert(2)] }))
        })
    });
    let result = fetch(
        &api,
        &settings(Provider::MicrosoftDefenderXdr, json!({})),
        options(20, 100),
    )
    .await?;

    assert!(result.complete && result.warnings.is_empty());
    let uids: Vec<&str> = result.events.iter().map(|e| e.event_uid.as_str()).collect();
    assert_eq!(uids, ["alert-1", "alert-2"]);
    assert_eq!(
        (
            result.fetched_count,
            result.rejected_count,
            result.request_count
        ),
        (3, 1, 3)
    );
    let sample = &result.samples[0];
    assert_eq!(
        sample.created_time.as_deref(),
        Some("2026-09-12T10:01:00.000Z")
    );
    assert_eq!(
        sample.event_time.as_deref(),
        Some("2026-09-12T09:00:00.000Z")
    );

    let requests = api.requests();
    let signed_in = &requests[0];
    assert!(signed_in
        .url
        .starts_with("https://login.microsoftonline.com/"));
    assert_eq!(
        field_of(signed_in, "grant_type").as_deref(),
        Some("client_credentials")
    );
    assert_eq!(field_of(signed_in, "client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        field_of(signed_in, "client_secret").as_deref(),
        Some(SECRET)
    );
    assert_eq!(
        field_of(signed_in, "scope").as_deref(),
        Some("https://graph.microsoft.com/.default")
    );
    assert_eq!(
        query_of(&requests[1], "$filter").as_deref(),
        Some("createdDateTime ge 2026-09-12T10:00:00.000Z and createdDateTime lt 2026-09-13T10:00:00.000Z")
    );
    assert_eq!(query_of(&requests[1], "$top").as_deref(), Some("100"));
    assert_eq!(requests[2].url, format!("{GRAPH}{ALERTS}?$skiptoken=p1"));
    let bearer = format!("Bearer {}", token(&["Ti.ReadWrite.All"]));
    assert!(requests[1..]
        .iter()
        .all(|r| r.header_value("authorization") == Some(bearer.as_str())));
    Ok(())
}

#[tokio::test]
async fn a_bounded_read_of_defender_cannot_say_where_to_go_on_from() -> TestResult {
    let connection = settings(Provider::MicrosoftDefenderXdr, json!({}));
    for (options, read, stopped) in [
        (
            options(2, 100),
            4,
            "Stopped after 2 alerts requests (the per-run request limit)",
        ),
        (
            options(20, 3),
            3,
            "Stopped after 3 alerts (the per-run record limit)",
        ),
    ] {
        let result = fetch(&microsoft(endless_alerts), &connection, options).await?;
        assert_eq!((result.complete, result.resume_after), (false, None));
        assert_eq!(result.events.len(), read);
        assert!(
            result.warnings[0].starts_with(stopped),
            "{:?}",
            result.warnings
        );
        assert!(result.warnings[0].contains("newest first"));
    }
    Ok(())
}

#[tokio::test]
async fn a_token_goes_to_microsoft_alone_and_a_refusal_never_says_a_secret() -> TestResult {
    let connection = settings(Provider::MicrosoftDefenderXdr, json!({}));
    for link in [
        "https://graph.microsoft.com.evil.example/v1.0/security/alerts_v2",
        "http://graph.microsoft.com/v1.0/security/alerts_v2",
        "not a link",
    ] {
        let api = microsoft(move |_, _| {
            Ok(answer(
                200,
                &json!({ "value": [], "@odata.nextLink": link }),
            ))
        });
        let error = fetch(&api, &connection, options(20, 100))
            .await
            .err()
            .ok_or(link)?;
        assert!(error.to_string().contains("link"), "{error}");
        // Where the link led was never asked.
        assert_eq!(api.requests().len(), 2, "{link}");
    }

    // A token from before that Graph stopped taking is asked for again, once.
    let api = microsoft(|_, before| match before {
        0 => endless_alerts(&HttpRequest::new(http::Method::GET, "", Duration::ZERO), 0),
        1 => Ok(answer(
            401,
            &json!({ "error": { "code": "InvalidAuthenticationToken" } }),
        )),
        _ => Ok(answer(200, &json!({ "value": [alert(9)] }))),
    });
    assert_eq!(
        fetch(&api, &connection, options(20, 100))
            .await?
            .events
            .len(),
        3
    );
    assert_eq!(asked(&api, TOKEN_PATH).len(), 2);

    let api = microsoft(|_, _| {
        let refusal = json!({ "error": { "code": "Authorization_RequestDenied", "message": format!("no {SECRET}") } });
        Ok(answer(403, &refusal))
    });
    let error = fetch(&api, &connection, options(20, 100))
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        (error.status(), error.code()),
        (Some(403), Some("Authorization_RequestDenied"))
    );
    let said = error.to_string();
    assert!(
        said.starts_with("Microsoft Defender XDR alerts request failed (HTTP 403): "),
        "{said}"
    );
    assert!(
        said.contains("SecurityAlert.Read.All") && !said.contains(SECRET),
        "{said}"
    );

    let api = FakeApi::new(|_, _| {
        let refusal = json!({ "error": "invalid_client", "error_description": format!("AADSTS7000215: {SECRET}"), "error_codes": [7000215] });
        Ok(answer(401, &refusal))
    });
    let said = fetch(&api, &connection, options(20, 100))
        .await
        .err()
        .ok_or("refused")?
        .to_string();
    assert!(
        said.starts_with("Microsoft Defender XDR token request failed (HTTP 401): "),
        "{said}"
    );
    assert!(
        said.contains("rejected the client secret") && !said.contains(SECRET),
        "{said}"
    );

    let api = FakeApi::new(|_, _| Err(timed_out()));
    let said = fetch(&api, &connection, options(20, 100))
        .await
        .err()
        .ok_or("timed out")?
        .to_string();
    assert_eq!(said, "Microsoft Defender XDR token request did not complete: Could not reach data source: Timeout Error.");
    Ok(())
}

#[tokio::test]
async fn a_test_of_defender_says_what_there_is_and_whether_it_may_block() -> TestResult {
    let indicators = "/api/indicators";
    let defender = move |roles: &'static [&'static str]| {
        FakeApi::new(move |request, before| {
            Ok(match path_of(request).as_str() {
                TOKEN_PATH => answer(
                    200,
                    &json!({ "access_token": token(roles), "expires_in": 3599 }),
                ),
                ALERTS => return endless_alerts(request, before),
                path if path == indicators => {
                    answer(200, &json!({ "value": [{ "id": "1" }, { "id": "2" }, {}] }))
                }
                other => answer(404, &json!({ "path": other })),
            })
        })
    };
    use CheckStatus::{Fail, Pass, Skip};
    let blocking = settings(
        Provider::MicrosoftDefenderXdr,
        json!({ "blockIndicators": true }),
    );
    let api = defender(&["Ti.ReadWrite.All"]);
    let made = checks(&api, &blocking).await?;
    assert_eq!(
        statuses(&made),
        [
            ("authentication", Pass),
            ("read-permission", Pass),
            ("detections-available", Pass),
            ("block-permission", Pass)
        ]
    );
    assert!(made[2]
        .2
        .starts_with("100+ alerts created in the last 24 hours and 100+ in the last 7 days."));
    assert!(
        made[3]
            .2
            .contains("OneUptime holds 2 of the 15,000 indicators"),
        "{}",
        made[3].2
    );
    let listed = asked(&api, indicators);
    assert!(listed[0]
        .url
        .starts_with("https://api.security.microsoft.com/"));
    assert_eq!(
        query_of(&listed[0], "$filter").as_deref(),
        Some("application eq 'OneUptime'")
    );
    // Nothing was written.
    assert!(api
        .requests()
        .iter()
        .all(|r| r.method == http::Method::GET || path_of(r) == TOKEN_PATH));

    let api = defender(&["Machine.Read.All"]);
    let made = checks(&api, &blocking).await?;
    assert_eq!(made[3].1, Fail);
    assert!(
        made[3].2.contains("does not hold Ti.ReadWrite.All"),
        "{}",
        made[3].2
    );
    assert!(asked(&api, indicators).is_empty());

    // With the switch off a connection only reads, and is only asked whether it may.
    let made = checks(&api, &settings(Provider::MicrosoftDefenderXdr, json!({}))).await?;
    assert_eq!(made.len(), 3);

    let refused = FakeApi::new(|_, _| Ok(answer(400, &json!({ "error": "unauthorized_client" }))));
    assert_eq!(
        statuses(&checks(&refused, &blocking).await?),
        [
            ("authentication", Fail),
            ("read-permission", Skip),
            ("detections-available", Skip),
            ("block-permission", Skip)
        ]
    );
    Ok(())
}

fn throttled(seconds: &str) -> Answer {
    let refusal = answer(429, &json!({ "error": { "code": "TooManyRequests" } }));
    Ok(with_header(refusal, "Retry-After", seconds))
}

#[tokio::test]
async fn a_throttled_read_says_when_microsoft_asked_to_be_asked_again() -> TestResult {
    let connection = settings(Provider::MicrosoftDefenderXdr, json!({}));
    let api = microsoft(|_, _| throttled("30"));
    let error = fetch(&api, &connection, options(20, 100))
        .await
        .err()
        .ok_or("throttled")?;
    assert_eq!(
        (error.status(), error.code()),
        (Some(429), Some("TooManyRequests"))
    );
    let said = error.to_string();
    assert!(said.contains("Microsoft Graph throttled the request; it asked to retry after 30 seconds. The next poll retries the same window."), "{said}");

    // The indicators' list says how long Defender asked to wait, and the check fails on it.
    let api = FakeApi::new(|request, before| match path_of(request).as_str() {
        TOKEN_PATH => Ok(answer(
            200,
            &json!({ "access_token": token(&["Ti.ReadWrite.All"]), "expires_in": 3599 }),
        )),
        ALERTS => endless_alerts(request, before),
        _ => throttled("90"),
    });
    let blocking = settings(
        Provider::MicrosoftDefenderXdr,
        json!({ "blockIndicators": true }),
    );
    let made = checks(&api, &blocking).await?;
    assert_eq!(made[3].1, CheckStatus::Fail);
    assert!(
        made[3].2.contains("was throttled")
            && made[3].2.contains("asked OneUptime to wait 90 seconds"),
        "{}",
        made[3].2
    );
    Ok(())
}

#[tokio::test]
async fn a_count_of_indicators_stops_at_what_a_tenant_can_hold() -> TestResult {
    // A list that never ends is read no further than the 15,000 a tenant takes.
    let api = FakeApi::new(|request, before| match path_of(request).as_str() {
        TOKEN_PATH => Ok(answer(
            200,
            &json!({ "access_token": token(&["Ti.ReadWrite.All"]), "expires_in": 3599 }),
        )),
        ALERTS => endless_alerts(request, before),
        _ => {
            let page: Vec<Value> = (0..10_000)
                .map(|id| json!({ "id": id.to_string() }))
                .collect();
            Ok(answer(200, &json!({ "value": page })))
        }
    });
    let blocking = settings(
        Provider::MicrosoftDefenderXdr,
        json!({ "blockIndicators": true }),
    );
    let made = checks(&api, &blocking).await?;
    assert_eq!(made[3].1, CheckStatus::Pass);
    assert!(
        made[3]
            .2
            .contains("OneUptime holds 15,000 of the 15,000 indicators"),
        "{}",
        made[3].2
    );
    assert_eq!(asked(&api, "/api/indicators").len(), 2);
    Ok(())
}

// ---- Sentinel ----------------------------------------------------------------------------------

const INCIDENTS: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/security-rg/providers/Microsoft.OperationalInsights/workspaces/sentinel-ws/providers/Microsoft.SecurityInsights/incidents";

fn incident(id: usize, minutes: i64) -> Value {
    json!({
        "name": format!("incident-{id}"), "type": "Microsoft.SecurityInsights/incidents",
        "properties": { "title": format!("Incident {id}"), "createdTimeUtc": iso(start() + Span::minutes(minutes)) }
    })
}

#[tokio::test]
async fn sentinel_s_incidents_are_read_oldest_first_and_a_bounded_read_goes_on_from_the_last(
) -> TestResult {
    let connection = settings(Provider::MicrosoftSentinel, json!({ "cloud": "usgov" }));
    // Azure's next link is the same list's, with where it got to: the fake counts the pages of it.
    let pages = |_: &HttpRequest, before: usize| {
        let at = before as i64 * 10;
        let next = format!("https://management.usgovcloudapi.net{INCIDENTS}?$skipToken=t{before}");
        Ok(answer(
            200,
            &json!({ "value": [incident(before, at), incident(before + 100, at + 5)], "nextLink": next }),
        ))
    };
    let api = microsoft(pages);
    let result = fetch(&api, &connection, options(2, 1000)).await?;
    assert!(!result.complete);
    assert_eq!(result.events.len(), 4);
    assert_eq!(result.resume_after, Some(start() + Span::minutes(15)));
    assert_eq!(result.warnings, ["Stopped after 2 incidents requests (the per-run request limit) before reading the whole window. Incidents are read oldest first; every incident created before 2026-09-12T10:15:00.000Z was read."]);
    let requests = api.requests();
    assert!(requests[0]
        .url
        .starts_with("https://login.microsoftonline.us/"));
    assert_eq!(
        field_of(&requests[0], "scope").as_deref(),
        Some("https://management.usgovcloudapi.net/.default")
    );
    assert_eq!(path_of(&requests[1]), INCIDENTS);
    assert_eq!(
        requests[2].url,
        format!("https://management.usgovcloudapi.net{INCIDENTS}?$skipToken=t0")
    );
    assert_eq!(
        query_of(&requests[1], "$orderby").as_deref(),
        Some("properties/createdTimeUtc asc")
    );
    assert_eq!(
        query_of(&requests[1], "$filter").as_deref(),
        Some("(properties/createdTimeUtc ge 2026-09-12T10:00:00.000Z) and (properties/createdTimeUtc lt 2026-09-13T10:00:00.000Z)")
    );

    // Out of order, nothing says what was read.
    let api = microsoft(|_, _| {
        let next = "https://management.usgovcloudapi.net/next";
        Ok(answer(
            200,
            &json!({ "value": [incident(1, 30), incident(2, 10)], "nextLink": next }),
        ))
    });
    let result = fetch(&api, &connection, options(1, 1000)).await?;
    assert_eq!(result.resume_after, None);
    assert!(result.warnings[1].contains("out of creation-time order"));
    Ok(())
}

#[tokio::test]
async fn a_test_of_sentinel_names_the_role_or_the_workspace_that_is_missing() -> TestResult {
    use CheckStatus::{Fail, Pass, Skip, Warn};
    let connection = settings(Provider::MicrosoftSentinel, json!({}));
    for (status, remedy) in [
        (403, "Microsoft Sentinel Reader"),
        (404, "confirm Microsoft Sentinel is enabled"),
    ] {
        let api = microsoft(move |_, _| {
            Ok(answer(
                status,
                &json!({ "error": { "code": "AuthorizationFailed" } }),
            ))
        });
        let made = checks(&api, &connection).await?;
        assert_eq!(
            statuses(&made),
            [
                ("authentication", Pass),
                ("read-permission", Fail),
                ("detections-available", Skip)
            ]
        );
        assert!(made[1].2.contains(remedy), "{}", made[1].2);
    }
    let quiet = microsoft(|_, _| Ok(answer(200, &json!({ "value": [] }))));
    let made = checks(&quiet, &connection).await?;
    assert_eq!(
        statuses(&made),
        [
            ("authentication", Pass),
            ("read-permission", Pass),
            ("detections-available", Warn)
        ]
    );

    for (change, why) in [
        (
            json!({ "cloud": "china" }),
            "Cloud must be \"public\" or \"usgov\"; received \"china\".",
        ),
        (
            json!({ "tenantId": "contoso" }),
            "must be the tenant GUID or a verified tenant domain",
        ),
        (
            json!({ "subscriptionId": "prod" }),
            "Subscription ID must be a GUID",
        ),
        (
            json!({ "resourceGroup": "rg/../x" }),
            "Resource group must be 1-90 characters",
        ),
        (
            json!({ "workspaceName": "-ws" }),
            "Workspace name must be 3-90 letters",
        ),
    ] {
        let refused = connector(Provider::MicrosoftSentinel, quiet.clone())?
            .validate_settings(&settings(Provider::MicrosoftSentinel, change));
        let said = refused.err().ok_or(why)?.to_string();
        assert!(said.contains(why), "{said}");
    }
    Ok(())
}

// ---- Entra ID ----------------------------------------------------------------------------------

const AUDITS: &str = "/v1.0/auditLogs/directoryAudits";
const SIGN_INS: &str = "/v1.0/auditLogs/signIns";
const BETA_SIGN_INS: &str = "/beta/auditLogs/signIns";
const RISKS: &str = "/v1.0/identityProtection/riskDetections";

fn value(records: Value) -> Answer {
    Ok(answer(200, &json!({ "value": records })))
}

fn refusal(status: u16, code: &str) -> Answer {
    Ok(answer(
        status,
        &json!({ "error": { "code": code, "message": "refused" } }),
    ))
}

/// A tenant with a record in each of Graph's logs.
fn graph(request: &HttpRequest) -> Answer {
    let at = iso(start() + Span::minutes(5));
    let user = "alice@contoso.example";
    match path_of(request).as_str() {
        AUDITS => {
            value(json!([{ "id": "a", "activityDisplayName": "Add user", "activityDateTime": at }]))
        }
        SIGN_INS => value(json!([
            { "id": "s", "createdDateTime": at, "userPrincipalName": user, "status": { "errorCode": 0 } },
            { "id": "s", "createdDateTime": at, "userPrincipalName": user, "status": { "errorCode": 0 } }
        ])),
        RISKS => value(
            json!([{ "id": "r", "riskEventType": "passwordSpray", "detectedDateTime": at, "riskLevel": "medium" }]),
        ),
        BETA_SIGN_INS => value(json!([
            { "id": "worked", "createdDateTime": at, "appId": "x", "status": { "errorCode": 0 } },
            { "id": "failed", "createdDateTime": at, "appId": "x", "status": { "errorCode": 70043 } }
        ])),
        other => Ok(answer(404, &json!({ "path": other }))),
    }
}

fn uids(result: &FetchResult) -> Vec<&str> {
    result
        .events
        .iter()
        .map(|event| event.event_uid.as_str())
        .collect()
}

#[tokio::test]
async fn entra_s_logs_are_read_one_after_the_other() -> TestResult {
    let api = microsoft(|request, _| graph(request));
    let connection = settings(
        Provider::MicrosoftEntraId,
        json!({ "includeBackgroundSignIns": true }),
    );
    let result = fetch(&api, &connection, options(200, 40_000)).await?;
    assert!(result.complete, "{:?}", result.warnings);
    assert_eq!(
        uids(&result),
        // An app's sign-in that failed is one event, though both lists of the beta have it here.
        [
            "entra:audit:a",
            "entra:signin:s",
            "entra:risk:r",
            "entra:signin:failed"
        ]
    );
    let checks: Vec<(&str, CheckStatus)> = result
        .checks
        .iter()
        .map(|c| (c.key.as_str(), c.status))
        .collect();
    let keys = [
        "read-directory-audits",
        "read-sign-ins",
        "read-risk-detections",
        "read-background-sign-ins",
        "read-app-sign-ins",
    ];
    assert_eq!(checks, keys.map(|key| (key, CheckStatus::Pass)));
    // Graph takes its end in, so the last moment asked for is the one before the window's end.
    assert_eq!(
        query_of(&asked(&api, AUDITS)[0], "$filter").as_deref(),
        Some("activityDateTime ge 2026-09-12T10:00:00.000Z and activityDateTime le 2026-09-13T09:59:59.999Z")
    );
    let beta: Vec<String> = asked(&api, BETA_SIGN_INS)
        .iter()
        .filter_map(|r| query_of(r, "$filter"))
        .collect();
    assert!(
        beta[0].ends_with(") and signInEventTypes/any(t: t eq 'nonInteractiveUser')"),
        "{beta:?}"
    );
    assert!(beta[1].ends_with(") and signInEventTypes/any(t: t eq 'servicePrincipal')"));

    // A poll that has less to spend reads less of each, and not nothing of the last.
    let api = microsoft(|request, before| {
        let next = format!("{GRAPH}{}?page={before}", path_of(request));
        Ok(answer(
            200,
            &json!({ "value": [{}], "@odata.nextLink": next }),
        ))
    });
    let result = fetch(&api, &connection, options(27, 40_000)).await?;
    assert!(!result.complete && result.resume_after.is_none());
    let pages = [AUDITS, SIGN_INS, RISKS, BETA_SIGN_INS].map(|path| asked(&api, path).len());
    assert_eq!(pages, [5, 10, 2, 10]);
    Ok(())
}

#[tokio::test]
async fn what_a_tenant_lacks_is_a_warning_unless_the_connection_is_for_it() -> TestResult {
    let premium = "Authentication_RequestFromNonPremiumTenantOrB2CTenant";
    let connection = settings(Provider::MicrosoftEntraId, json!({}));
    let api = microsoft(move |request, _| match path_of(request).as_str() {
        SIGN_INS => refusal(403, premium),
        RISKS => refusal(403, "Authorization_RequestDenied"),
        _ => graph(request),
    });
    let result = fetch(&api, &connection, options(200, 40_000)).await?;
    // Reading the window again would not mend either.
    assert!(result.complete);
    assert_eq!(uids(&result), ["entra:audit:a"]);
    assert!(result.warnings[0].starts_with(
        "Sign-ins were not read: this tenant has no Microsoft Entra ID P1 or P2 license"
    ));
    assert!(result.warnings[1].starts_with("Risk detections were not read: "));
    let risk = &result.checks[2];
    assert_eq!(risk.status, CheckStatus::Warn);
    assert!(risk
        .remediation
        .as_deref()
        .is_some_and(|said| said.contains("IdentityRiskEvent.Read.All")));
    let details = result.details.unwrap_or_default();
    assert_eq!(
        details.get("signInsUnavailable"),
        Some(&json!("premium-license-required"))
    );
    assert_eq!(
        details.get("riskDetectionsUnavailable"),
        Some(&json!("refused"))
    );

    // One that may not come again leaves the window to be read again.
    let api = microsoft(|request, _| match path_of(request).as_str() {
        RISKS => refusal(503, "ServiceUnavailable"),
        _ => graph(request),
    });
    let result = fetch(&api, &connection, options(200, 40_000)).await?;
    assert!(!result.complete);
    assert_eq!(result.events.len(), 2);

    // The connection's own logs fail the run, which keeps what was read before them.
    let api = microsoft(|request, _| match path_of(request).as_str() {
        SIGN_INS => refusal(403, "Authorization_RequestDenied"),
        _ => graph(request),
    });
    let error = fetch(&api, &connection, options(200, 40_000))
        .await
        .err()
        .ok_or("failed")?;
    assert!(error
        .to_string()
        .starts_with("Microsoft Entra ID sign-ins request failed (HTTP 403)"));
    let checks: Vec<(&str, CheckStatus)> = error
        .checks()
        .iter()
        .map(|c| (c.key.as_str(), c.status))
        .collect();
    assert_eq!(
        checks,
        [
            ("read-directory-audits", CheckStatus::Pass),
            ("read-sign-ins", CheckStatus::Fail)
        ]
    );
    let summary = error.summary().ok_or("no summary")?;
    assert_eq!((summary.fetched_count, summary.request_count), (1, 3));
    Ok(())
}

#[tokio::test]
async fn the_microsoft_365_audit_log_is_subscribed_to_and_read_item_by_item() -> TestResult {
    let feed = format!("/api/v1.0/{TENANT}/activity/feed");
    let manage = "https://manage.office.com";
    let audit = {
        let feed = feed.clone();
        move |request: &HttpRequest| -> Answer {
            let path = path_of(request);
            let kind = query_of(request, "contentType").unwrap_or_default();
            Ok(match path.strip_prefix(&feed).unwrap_or("") {
                "/subscriptions/list" => answer(
                    200,
                    &json!([{ "contentType": "Audit.Exchange", "status": "enabled" }]),
                ),
                "/subscriptions/start" if kind == "Audit.General" => answer(
                    403,
                    &json!({ "error": { "code": "AF20023", "message": "disabled by an admin" } }),
                ),
                "/subscriptions/start" => answer(200, &json!({ "status": "enabled" })),
                "/subscriptions/content" if query_of(request, "page").is_some() => {
                    answer(200, &json!([]))
                }
                "/subscriptions/content" if kind == "Audit.Exchange" => with_header(
                    answer(
                        200,
                        &json!([{ "contentUri": format!("{manage}/blob/1"), "contentCreated": "2026-09-12T11:00:00Z" }]),
                    ),
                    "NextPageUri",
                    &format!("{manage}{feed}/subscriptions/content?page=2"),
                ),
                "/subscriptions/content" => answer(200, &json!([])),
                _ if path == "/blob/1" => answer(
                    200,
                    &json!([
                        { "Id": "m1", "RecordType": 1, "Operation": "New-InboxRule", "CreationTime": "2026-09-12T10:30:00" },
                        { "Id": "m2", "RecordType": 2, "Operation": "MailItemsAccessed", "CreationTime": "2026-09-12T10:30:00" }
                    ]),
                ),
                _ => return graph(request),
            })
        }
    };
    let api = microsoft(move |request, _| audit(request));
    let connection = settings(
        Provider::MicrosoftEntraId,
        json!({ "includeMicrosoft365Audit": true }),
    );
    // Within the week the log keeps, and a day long.
    let end = Utc::now() - Span::hours(1);
    let window = FetchWindow {
        start: end - Span::hours(20),
        end,
    };
    let read = |purpose| {
        let options = FetchOptions {
            purpose,
            ..options(200, 40_000)
        };
        let (api, connection) = (api.clone(), connection.clone());
        async move {
            connector(connection.provider, api)?
                .fetch_events(&connection, window, &options)
                .await
        }
    };
    let result = read(FetchPurpose::Poll).await?;
    assert!(uids(&result).contains(&"m365:m1") && !uids(&result).contains(&"m365:m2"));
    let check = result.checks.last().ok_or("no check")?;
    assert_eq!(
        (check.key.as_str(), check.status),
        ("read-microsoft-365", CheckStatus::Warn)
    );
    assert!(check.message.starts_with("1 of 2 audit records in 1 content blob are activity a security team acts on. Subscribed to Audit.SharePoint on this run."), "{}", check.message);
    assert!(
        result
            .warnings
            .iter()
            .any(|said| said.contains("Audit.General")),
        "{:?}",
        result.warnings
    );
    // A content type no one may read does not hold the window.
    assert!(result.complete);

    let started = asked(&api, &format!("{feed}/subscriptions/start"));
    assert_eq!(started.len(), 2);
    assert_eq!(json_of(&started[0]), json!({}));
    let listed = &asked(&api, &format!("{feed}/subscriptions/content"))[0];
    assert_eq!(
        query_of(listed, "PublisherIdentifier").as_deref(),
        Some(TENANT)
    );
    let from = query_of(listed, "startTime").unwrap_or_default();
    assert_eq!(from, iso(window.start)[..19]);
    let scopes: Vec<Option<String>> = asked(&api, TOKEN_PATH)
        .iter()
        .map(|r| field_of(r, "scope"))
        .collect();
    assert_eq!(
        scopes,
        [
            Some("https://graph.microsoft.com/.default".to_owned()),
            Some("https://manage.office.com/.default".to_owned())
        ]
    );

    // None of it is late: a late sweep does not download it again.
    let before = api.requests().len();
    read(FetchPurpose::LateSweep).await?;
    let again: Vec<String> = api.requests()[before..].iter().map(path_of).collect();
    assert!(
        again.iter().all(|path| !path.starts_with(&feed)),
        "{again:?}"
    );

    // The log names a tenant by its GUID alone.
    let by_domain = settings(
        Provider::MicrosoftEntraId,
        json!({ "tenantId": "contoso.onmicrosoft.com", "includeMicrosoft365Audit": true }),
    );
    let refused = connector(by_domain.provider, api)?.validate_settings(&by_domain);
    assert!(refused.err().is_some_and(|error| error
        .to_string()
        .contains("must be the tenant GUID to read the Microsoft 365 audit log")));
    Ok(())
}

#[tokio::test]
async fn a_test_of_entra_fails_for_its_own_logs_and_warns_of_the_rest() -> TestResult {
    use CheckStatus::{Fail, Pass, Skip, Warn};
    let everything = json!({ "includeBackgroundSignIns": true, "includeMicrosoft365Audit": true });
    let connection = settings(Provider::MicrosoftEntraId, everything);
    let api = microsoft(|request, _| match path_of(request).as_str() {
        BETA_SIGN_INS => refusal(400, "BadRequest"),
        path if path.ends_with("/subscriptions/list") => refusal(401, "AF10001"),
        _ => graph(request),
    });
    let made = checks(&api, &connection).await?;
    assert_eq!(
        statuses(&made),
        [
            ("authentication", Pass),
            ("read-sign-ins", Pass),
            ("read-directory-audits", Pass),
            ("read-risk-detections", Pass),
            ("read-background-and-app-sign-ins", Warn),
            ("read-microsoft-365", Fail),
            ("detections-available", Pass)
        ]
    );
    assert!(
        made[1].2.contains("alice@contoso.example signed in"),
        "{}",
        made[1].2
    );
    assert!(
        made[4]
            .2
            .contains("Turn the Background and app sign-ins option off"),
        "{}",
        made[4].2
    );
    assert!(made[5].2.contains("ActivityFeed.Read"), "{}", made[5].2);
    assert!(
        made[6].2.starts_with(
            "2 sign-ins, 1 directory change and 1 risk detection in the last 24 hours."
        ),
        "{}",
        made[6].2
    );

    let api = microsoft(|request, _| match path_of(request).as_str() {
        AUDITS => refusal(403, "Authorization_RequestDenied"),
        _ => graph(request),
    });
    let made = checks(&api, &settings(Provider::MicrosoftEntraId, json!({}))).await?;
    assert_eq!(
        statuses(&made),
        [
            ("authentication", Pass),
            ("read-sign-ins", Pass),
            ("read-directory-audits", Fail),
            ("read-risk-detections", Pass),
            ("detections-available", Skip)
        ]
    );
    Ok(())
}
