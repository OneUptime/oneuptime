//! AWS Security Hub against a fake of its endpoint, held to Node's suites
//! (`AwsSecurityHubConnector.test.ts`, `AwsSecurityHubClient.test.ts`).

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use ou_http_kit::{sign_aws_request, AwsSignInput};
use ou_security_connectors::testing::{answer, json_of, timed_out, with_header, FakeApi};
use ou_security_connectors::{
    connector, iso, CheckStatus, ConnectorSettings, FetchOptions, FetchPurpose, FetchResult,
    FetchWindow, HttpBody, HttpRequest, HttpResponse, Provider, TestOptions, TestResult,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration as StdDuration;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const TEMPORARY_KEY_ID: &str = "ASIAIOSFODNN7EXAMPLE";
const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
const SESSION_TOKEN: &str = "FwoGZXIvYXdzEBYaDHNlc3Npb24tdG9rZW4tZm9yLXRlc3RzLW9ubHk=";

fn settings(region: &str, key_id: &str, secrets: Value) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::AwsSecurityHub,
        config: members(json!({ "region": region, "accessKeyId": key_id })),
        secrets: members(secrets),
        alerting_only: false,
        blocking: None,
    }
}

fn usual() -> ConnectorSettings {
    settings("us-east-1", KEY_ID, json!({ "secretAccessKey": SECRET }))
}

fn finding(id: &str, created: Option<DateTime<Utc>>) -> Value {
    let mut finding = json!({
        "Id": format!("arn:aws:guardduty:us-east-1:193043430472:detector/d4b0/finding/{id}"),
        "AwsAccountId": "193043430472",
        "FirstObservedAt": "2026-09-12T12:20:00Z",
        "Severity": { "Label": "MEDIUM" },
        "Title": format!("SSH brute force against i-{id}."),
    });
    if let Some(created) = created {
        finding["CreatedAt"] = iso(created).into();
    }
    finding
}

fn page(findings: &[Value], next: Option<&str>) -> HttpResponse {
    let mut body = json!({ "Findings": findings });
    if let Some(next) = next {
        body["NextToken"] = next.into();
    }
    answer(200, &body)
}

fn refused(status: u16, code: &str, message: &str) -> HttpResponse {
    answer(status, &json!({ "__type": code, "Message": message }))
}

/// An endpoint that gives `answers` one after the other.
fn endpoint(answers: Vec<HttpResponse>) -> Arc<FakeApi> {
    FakeApi::new(move |_, before| answers.get(before).cloned().ok_or_else(timed_out))
}

fn window() -> FetchWindow {
    // To the millisecond, as a finding's creation is written: a read's resume point is one.
    let hour_ago = Utc::now() - Duration::hours(1);
    let end = DateTime::from_timestamp_millis(hour_ago.timestamp_millis()).unwrap_or(hour_ago);
    FetchWindow {
        start: end - Duration::hours(2),
        end,
    }
}

async fn fetch(
    api: &Arc<FakeApi>,
    window: FetchWindow,
    limits: (u64, usize),
) -> Outcome<FetchResult> {
    let options = FetchOptions {
        max_requests: limits.0,
        max_events: limits.1,
        request_timeout: StdDuration::from_secs(30),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 15,
    };
    Ok(connector(Provider::AwsSecurityHub, api.clone())?
        .fetch_events(&usual(), window, &options)
        .await?)
}

async fn test(api: &Arc<FakeApi>, settings: &ConnectorSettings) -> Outcome<TestResult> {
    let options = TestOptions {
        request_timeout: StdDuration::from_secs(30),
        skip_availability: false,
    };
    Ok(connector(Provider::AwsSecurityHub, api.clone())?
        .test_connection(settings, &options)
        .await)
}

fn statuses(tested: &TestResult) -> Vec<CheckStatus> {
    tested.checks.iter().map(|check| check.status).collect()
}

/// Whether AWS, knowing the key, would take `request`: it signs the very body it carries.
fn is_signed(
    request: &HttpRequest,
    host: &str,
    key_id: &str,
    token: &str,
    region: &str,
) -> Outcome {
    let dated = request.header_value("X-Amz-Date").ok_or("no date")?;
    let now = NaiveDateTime::parse_from_str(dated, "%Y%m%dT%H%M%SZ")?.and_utc();
    let Some(HttpBody::Text(body)) = &request.body else {
        return Err("no body".into());
    };
    let expected = sign_aws_request(&AwsSignInput {
        method: "POST",
        host,
        path: "/findings",
        query: &[],
        headers: &[("Content-Type", "application/json")],
        body: body.as_bytes(),
        access_key_id: key_id,
        secret_access_key: SECRET,
        session_token: Some(token),
        region,
        service: "securityhub",
        now,
    });
    let signature = |headers: &[(String, String)]| {
        headers
            .iter()
            .find(|(name, _)| name == "Authorization")
            .map(|(_, value)| value.clone())
    };
    assert_eq!(signature(&request.headers), signature(&expected));
    let signed = signature(&request.headers).unwrap_or_default();
    let day = now.format("%Y%m%d");
    let scope =
        format!("AWS4-HMAC-SHA256 Credential={key_id}/{day}/{region}/securityhub/aws4_request, ");
    assert!(signed.starts_with(&scope), "{signed}");
    let sent_token = request.header_value("X-Amz-Security-Token");
    assert_eq!(sent_token.unwrap_or_default(), token);
    Ok(())
}

#[tokio::test]
async fn findings_are_read_by_their_creation_page_after_page_with_signed_requests() -> Outcome {
    let window = window();
    let at = |minutes: i64| window.start + Duration::minutes(minutes);
    let api = endpoint(vec![
        page(
            &[finding("a1", Some(at(1))), finding("a2", Some(at(2)))],
            Some("next-1"),
        ),
        page(
            &[finding("a3", Some(at(3))), json!({ "Title": "no id" })],
            None,
        ),
    ]);
    let read = fetch(&api, window, (20, 10_000)).await?;
    assert!(read.complete);
    assert_eq!(
        (read.fetched_count, read.rejected_count, read.request_count),
        (4, 1, 2)
    );
    let uids: Vec<&str> = read
        .events
        .iter()
        .map(|event| event.event_uid.rsplit('/').next().unwrap_or_default())
        .collect();
    assert_eq!(uids, ["a1", "a2", "a3"]);
    assert_eq!(read.samples.len(), 2);
    assert_eq!(read.samples[0].created_time, Some(iso(at(1))));
    assert_eq!(
        read.samples[0].event_time.as_deref(),
        Some("2026-09-12T12:20:00Z")
    );

    let requests = api.requests();
    assert_eq!(requests.len(), 2);
    let first = json!({
        "Filters": { "CreatedAt": [{ "Start": iso(window.start), "End": iso(window.end) }] },
        "SortCriteria": [{ "Field": "CreatedAt", "SortOrder": "asc" }],
        "MaxResults": 100
    });
    assert_eq!(json_of(&requests[0]), first);
    let mut second = first;
    second["NextToken"] = "next-1".into();
    assert_eq!(json_of(&requests[1]), second);
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://securityhub.us-east-1.amazonaws.com/findings"
        );
        is_signed(
            request,
            "securityhub.us-east-1.amazonaws.com",
            KEY_ID,
            "",
            "us-east-1",
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn a_read_that_stops_names_the_creation_it_got_to_only_when_it_can() -> Outcome {
    let window = window();
    let at = |minutes: i64| window.start + Duration::minutes(minutes);
    let many = |minutes: &[Option<i64>]| {
        let findings: Vec<Value> = minutes
            .iter()
            .enumerate()
            .map(|(id, minute)| finding(&format!("f{id}"), minute.map(at)))
            .collect();
        endpoint(vec![page(&findings, Some("more")), page(&[], None)])
    };
    let in_order = [Some(1), Some(2), Some(3)];

    let read = fetch(&many(&in_order), window, (1, 10_000)).await?;
    assert_eq!((read.complete, read.resume_after), (false, Some(at(3))));
    assert_eq!(read.warnings, [format!("Stopped after 1 findings requests (the per-run request limit) before the window was fully read. The last finding read was created at {}.", iso(at(3)))]);

    let read = fetch(&many(&in_order), window, (20, 2)).await?;
    assert_eq!(
        (read.events.len(), read.complete, read.resume_after),
        (2, false, Some(at(2)))
    );
    assert!(read
        .warnings
        .concat()
        .starts_with("Stopped after 2 findings (the per-run record limit)"));

    let read = fetch(&many(&[Some(2), Some(1)]), window, (1, 100)).await?;
    assert_eq!((read.complete, read.resume_after), (false, None));
    assert!(read.warnings.concat().contains("out of CreatedAt order"));
    let read = fetch(&many(&[None, None]), window, (1, 100)).await?;
    assert_eq!((read.complete, read.resume_after), (false, None));
    assert!(read
        .warnings
        .concat()
        .contains("no resume point is reported"));
    Ok(())
}

#[tokio::test]
async fn a_test_reads_one_finding_then_counts_a_day_and_a_week() -> Outcome {
    let found: Vec<Value> = (0..3)
        .map(|id| finding(&format!("f{id}"), Some(Utc::now())))
        .collect();
    let api = endpoint(vec![
        page(&found[..1], Some("AQICAHhNextPageToken")),
        page(&found[..2], None),
        page(&found, Some("AQICAHhNextPageToken")),
    ]);
    let temporary = settings(
        "eu-central-1",
        TEMPORARY_KEY_ID,
        json!({ "secretAccessKey": SECRET, "sessionToken": SESSION_TOKEN }),
    );
    let tested = test(&api, &temporary).await?;
    assert_eq!(statuses(&tested), [CheckStatus::Pass; 3]);
    let keys: Vec<&str> = tested
        .checks
        .iter()
        .map(|check| check.key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["authentication", "read-permission", "detections-available"]
    );
    assert_eq!(
        tested.checks[2].message,
        "2 findings created in the last 24 hours and 3+ in the last 7 days."
    );
    assert_eq!(
        tested.checks[2].details,
        Some(json!({
            "createdLast24h": 2, "hasMoreLast24h": false, "createdLast7d": 3, "hasMoreLast7d": true
        }))
    );
    let requests = api.requests();
    let sizes: Vec<Value> = requests
        .iter()
        .map(|request| json_of(request)["MaxResults"].clone())
        .collect();
    assert_eq!(sizes, [json!(1), json!(100), json!(100)]);
    for request in &requests {
        is_signed(
            request,
            "securityhub.eu-central-1.amazonaws.com",
            TEMPORARY_KEY_ID,
            SESSION_TOKEN,
            "eu-central-1",
        )?;
    }

    let one = endpoint(vec![
        page(&[], None),
        page(&found[..1], None),
        page(&found[..1], None),
    ]);
    let tested = test(&one, &usual()).await?;
    assert!(tested.checks[1]
        .message
        .contains("no finding was created in the last 24 hours"));
    assert_eq!(
        tested.checks[2].message,
        "1 finding created in the last 24 hours and 1 in the last 7 days."
    );
    let none = endpoint(vec![page(&[], None); 3]);
    let tested = test(&none, &usual()).await?;
    assert_eq!(tested.checks[2].status, CheckStatus::Warn);
    assert!(tested.checks[2]
        .message
        .contains("No findings were created in the last 7 days"));
    Ok(())
}

#[tokio::test]
async fn a_refusal_says_whether_the_key_or_the_policy_is_wrong_and_what_to_do() -> Outcome {
    use CheckStatus::{Fail, Pass, Skip};
    let of_key = vec![Fail, Skip, Skip];
    let of_policy = vec![Pass, Fail, Skip];
    let html = |status: u16, body: &str| {
        HttpResponse::new(status, body, std::collections::BTreeMap::new())
    };
    for (response, expected, says, remedy) in [
        (refused(403, "InvalidSignatureException", "The request signature we calculated does not match the signature you provided."), &of_key, "The Secret access key does not match the Access key ID", "Open IAM > Users"),
        (refused(400, "UnrecognizedClientException", "The security token included in the request is invalid."), &of_key, "AWS does not recognize the Access key ID", "Open IAM > Users"),
        (refused(403, "ExpiredTokenException", "The security token included in the request is expired"), &of_key, "The temporary credentials have expired.", "Issue new credentials with STS"),
        (refused(403, "InvalidSignatureException", "Signature expired: 20260912T120000Z is now earlier than 20260912T121000Z"), &of_key, "server clock is more than 5 minutes off", "fix NTP"),
        (refused(403, "AccessDeniedException", "User: arn:aws:iam::123456789012:user/oneuptime is not authorized to perform: securityhub:GetFindings"), &of_policy, "is not allowed to call securityhub:GetFindings", "Allow securityhub:GetFindings"),
        (refused(401, "InvalidAccessException", "Account 123456789012 is not subscribed to AWS Security Hub"), &of_policy, "Security Hub is not enabled for this account", "Enable Security Hub in this Region"),
        // A code in the header, with the address the service adds to it.
        (with_header(answer(403, &json!({ "Message": "no" })), "x-amzn-ErrorType", "com.amazon.coral.service#AccessDeniedException:http://internal.amazon.com/coral/"), &of_policy, "is not allowed to call", "Allow securityhub:GetFindings"),
        // No code at all: its words say, or nothing does.
        (answer(403, &json!({ "message": "The security token included in the request is invalid" })), &of_key, "AWS does not recognize the Access key ID", "Open IAM > Users"),
        (html(403, "<html>Forbidden</html>"), &of_key, "without naming an error code", "AWS answered 403 without an error code"),
        (html(404, "not found"), &of_key, "Check the Region code.", "No Security Hub endpoint answered"),
        (html(429, ""), &of_key, "(empty response body)", "Wait a minute and test again."),
        (html(503, "upstream"), &of_key, "the next poll retries", "server-side problem"),
    ] {
        let tested = test(&endpoint(vec![response]), &usual()).await?;
        assert_eq!(&statuses(&tested), expected, "{says}");
        let failed = tested.checks.iter().find(|check| check.status == Fail).ok_or("nothing failed")?;
        assert!(failed.message.contains(says), "{}", failed.message);
        let remediation = failed.remediation.as_deref().unwrap_or_default();
        assert!(remediation.contains(remedy), "{remediation}");
    }

    let tested = test(&FakeApi::new(|_, _| Err(timed_out())), &usual()).await?;
    assert_eq!(statuses(&tested), of_key);
    assert!(tested.checks[0].message.contains("did not complete"));
    assert!(tested.checks[0]
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("securityhub.<region>.amazonaws.com"));

    // Counting is asked for after both: what it meets does not unsay them.
    let api = endpoint(vec![
        page(&[], None),
        refused(429, "ThrottlingException", "Rate exceeded"),
    ]);
    let tested = test(&api, &usual()).await?;
    assert_eq!(statuses(&tested), [Pass, Pass, Fail]);
    assert!(tested.checks[2]
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("throttling"));
    Ok(())
}

#[tokio::test]
async fn no_error_holds_the_secret_or_the_session_token() -> Outcome {
    let echo = format!("bad request signed by {SECRET} with {SESSION_TOKEN}");
    let api = FakeApi::new(move |_, _| Ok(refused(400, "ValidationException", &echo)));
    let temporary = settings(
        "us-east-1",
        TEMPORARY_KEY_ID,
        json!({ "secretAccessKey": SECRET, "sessionToken": SESSION_TOKEN }),
    );
    let printed = format!("{:?}", test(&api, &temporary).await?);
    assert!(printed.contains("bad request signed by"), "{printed}");
    assert!(
        !printed.contains(SECRET) && !printed.contains(SESSION_TOKEN),
        "{printed}"
    );
    Ok(())
}

#[tokio::test]
async fn settings_that_cannot_work_are_refused_by_the_name_the_form_gives_them() -> Outcome {
    let api = endpoint(Vec::new());
    let hub = connector(Provider::AwsSecurityHub, api.clone())?;
    let key = json!({ "secretAccessKey": SECRET });
    for (given, says) in [
        (
            settings("", KEY_ID, key.clone()),
            "Region must be an AWS Region code",
        ),
        (
            settings("us-east-1.evil.example", KEY_ID, key.clone()),
            "Region must be an AWS Region code",
        ),
        (
            settings("us-east-1", "nope", key.clone()),
            "Access key ID must be 16-128 letters or digits",
        ),
        (
            settings("us-east-1", KEY_ID, json!({})),
            "Secret access key is required.",
        ),
        (
            settings("us-east-1", TEMPORARY_KEY_ID, key.clone()),
            "Session token is required for a temporary access key",
        ),
        (
            settings(
                "us-east-1",
                KEY_ID,
                json!({ "secretAccessKey": SECRET, "sessionToken": SESSION_TOKEN }),
            ),
            "Session token must be empty for a long-lived access key",
        ),
    ] {
        let refused = hub.validate_settings(&given).err().ok_or(says)?;
        assert!(refused.message().starts_with(says), "{refused}");
        let tested = test(&api, &given).await?;
        assert_eq!(
            statuses(&tested),
            [CheckStatus::Fail, CheckStatus::Skip, CheckStatus::Skip]
        );
    }
    for given in [
        usual(),
        settings(
            "US-East-1",
            KEY_ID,
            json!({ "secretAccessKey": SECRET, "sessionToken": null }),
        ),
        settings(
            "us-gov-west-1",
            KEY_ID,
            json!({ "secretAccessKey": SECRET, "sessionToken": "  " }),
        ),
    ] {
        hub.validate_settings(&given)?;
    }
    assert!(api.requests().is_empty());
    Ok(())
}
