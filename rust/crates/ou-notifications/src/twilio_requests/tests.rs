//! Pinned to what Node's `TwilioWebhookSignature`, twilio-node's `validateRequest` (with
//! `url-parse`) and `TwilioCallbackRefusalLog` do: `tests/fixtures/twilio_requests.json` holds
//! what they gave.

use super::*;
use crate::provider_webhooks::{
    twilio_callbacks_counted, CountedCallbacks, InMemoryTwilioAccounts,
};
use axum::http::{HeaderName, HeaderValue};
use chrono::TimeZone;
use serde_json::Value;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const PROJ: &str = "5d2e8a1f-7b3c-4e9d-8a6f-1c2b3d4e5f60";

/// What the Node code gave.
fn golden() -> Result<Value, AnyError> {
    Ok(serde_json::from_str(include_str!(
        "../../tests/fixtures/twilio_requests.json"
    ))?)
}

fn at_ten() -> Result<DateTime<Utc>, AnyError> {
    let ten = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0);
    Ok(ten.single().ok_or("no time")?)
}

/// The values of a fixture list.
fn list<'a>(golden: &'a Value, name: &str) -> Result<&'a Vec<Value>, AnyError> {
    golden[name]
        .as_array()
        .ok_or_else(|| format!("no {name} in the fixture").into())
}

/// A text of a fixture.
fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, AnyError> {
    value[name]
        .as_str()
        .ok_or_else(|| format!("no text {name} in {value}").into())
}

/// An account SID as Twilio makes one, made here at run time.
fn account_sid() -> String {
    concat!("AC", "0123456789abcdef", "0123456789abcdef").to_string()
}

fn signer(account_sid: &str, auth_token: &str) -> TwilioSigner {
    TwilioSigner {
        account_sid: account_sid.to_string(),
        auth_token: auth_token.to_string(),
    }
}

fn params(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn headers(pairs: &[(&str, &str)]) -> Result<HeaderMap, AnyError> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(value)?,
        );
    }
    Ok(map)
}

#[test]
fn a_signature_is_the_one_twilio_makes() -> TestResult {
    let golden = golden()?;
    let sid = account_sid();
    // Posted as Node's test posted them: a parameter posted three times, twice the same.
    let posted = params(&[
        ("Digits", "1"),
        ("AccountSid", &sid),
        ("CallSid", "CA42"),
        ("Called", "+15551234567"),
        ("Multi", "b"),
        ("Multi", "a"),
        ("Multi", "b"),
        ("Empty", ""),
        ("é", "x"),
        ("Z", "1"),
        ("a", "2"),
    ]);
    for case in list(&golden, "signatures")? {
        assert_eq!(
            expected_twilio_signature("auth-token-fixture", text(case, "url")?, &posted),
            text(case, "signature")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn a_url_is_checked_with_and_without_its_port_as_url_parse_writes_it() -> TestResult {
    let golden = golden()?;
    for case in list(&golden, "urlVariants")? {
        let (with_port, without_port) = twilio_url_variants(text(case, "url")?);
        assert_eq!(with_port, text(case, "withPort")?, "{case}");
        assert_eq!(without_port, text(case, "withoutPort")?, "{case}");
    }

    // A signature over one URL is taken at another exactly where twilio-node takes it.
    let validate = &golden["validate"];
    let urls: Vec<String> = list(validate, "urls")?
        .iter()
        .filter_map(|url| url.as_str().map(str::to_string))
        .collect();
    let valid: Vec<(usize, usize)> = list(validate, "valid")?
        .iter()
        .filter_map(|pair| Some((pair[0].as_u64()? as usize, pair[1].as_u64()? as usize)))
        .collect();
    let posted = params(&[("A", "1")]);
    for (signed, signed_url) in urls.iter().enumerate() {
        let signature = expected_twilio_signature("tok", signed_url, &posted);
        for (checked, checked_url) in urls.iter().enumerate() {
            assert_eq!(
                is_signed_with_auth_token(
                    &signature,
                    "tok",
                    std::slice::from_ref(checked_url),
                    &posted
                ),
                valid.contains(&(signed, checked)),
                "signed at {signed_url}, checked at {checked_url}"
            );
        }
    }
    // No signature, and no auth token, is any account's.
    let signature = expected_twilio_signature("tok", &urls[0], &posted);
    assert!(!is_signed_with_auth_token("", "tok", &urls, &posted));
    assert!(!is_signed_with_auth_token(&signature, "", &urls, &posted));
    assert!(!is_signed_with_auth_token(
        &signature[1..],
        "tok",
        &urls,
        &posted
    ));
    Ok(())
}

#[test]
fn a_request_is_checked_at_every_url_twilio_may_have_signed() -> TestResult {
    let golden = golden()?;
    for case in list(&golden, "webhookUrls")? {
        let pairs: Vec<(String, String)> = case["headers"]
            .as_object()
            .ok_or("no headers")?
            .iter()
            .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_string()))
            .collect();
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let headers = headers(&pairs)?;
        let expected: Vec<&str> = list(case, "urls")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for base in [
            "https://oneuptime.example.com",
            "https://oneuptime.example.com/",
        ] {
            let addresses = public_addresses(&headers, text(case, "url")?, Some(base));
            assert_eq!(addresses, expected, "{case}");
        }
    }
    // The path is the one the request came to, whatever a header says of it.
    let headers = headers(&[
        ("host", "oneuptime.example.com"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-uri", "/api/another"),
    ])?;
    let expected = [format!("https://oneuptime.example.com{KEYPAD_URL}")];
    assert_eq!(public_addresses(&headers, KEYPAD_URL, None), expected);
    assert_eq!(public_path("/api/notification"), "/notification");
    assert_eq!(public_path("/api/notificationx"), "/api/notificationx");
    Ok(())
}

#[test]
fn a_log_line_leaves_out_what_is_secret() -> TestResult {
    let golden = golden()?;
    let sid = account_sid();
    let described = &golden["describeSid"];
    assert_eq!(
        describe_twilio_account_sid(&sid),
        text(described, "madeByTwilio")?
    );
    let marked = format!("{}!{}", &sid[..20], &sid[20..]);
    assert_eq!(
        describe_twilio_account_sid(&marked),
        text(described, "withAMark")?
    );
    assert_eq!(
        describe_twilio_account_sid("AC-1234"),
        text(described, "short")?
    );
    assert_eq!(describe_twilio_account_sid(""), text(described, "empty")?);

    for case in list(&golden, "describeUrl")? {
        let secrets: Vec<&str> = list(case, "secrets")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            describe_twilio_webhook_url(text(case, "url")?, &secrets),
            text(case, "words")?,
            "{case}"
        );
    }

    // An account is never written whole: not its SID, and nothing of its auth token.
    let account = signer(&sid, "auth-token-fixture");
    let debug = format!("{account:?}");
    assert_eq!(
        debug,
        "TwilioSigner { account_sid: \"Twilio account AC…cdef\", .. }"
    );
    Ok(())
}

#[test]
fn a_signature_header_is_read_as_express_reads_it() -> TestResult {
    assert_eq!(twilio_signature(&HeaderMap::new()), "");
    assert_eq!(
        twilio_signature(&headers(&[(TWILIO_SIGNATURE_HEADER, " abc= ")])?),
        "abc="
    );
    // Sent twice, its values are joined: no one signature.
    assert_eq!(
        twilio_signature(&headers(&[
            (TWILIO_SIGNATURE_HEADER, "abc="),
            (TWILIO_SIGNATURE_HEADER, "def=")
        ])?),
        "abc=, def="
    );
    Ok(())
}

/// A source of accounts that cannot be read.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl TwilioAccountSource for Unreadable {
    async fn project_accounts(&self, _project_id: &str) -> Result<Vec<TwilioSigner>, DbError> {
        Err(DbError::Database("the configs cannot be read".to_string()))
    }

    async fn server_account(&self) -> Result<Option<TwilioSigner>, DbError> {
        Err(DbError::Database("the settings cannot be read".to_string()))
    }
}

/// The keypad address of a call, as Twilio was given it.
const KEYPAD_URL: &str = "/api/user-notification-log-timeline/call/gather-input/abc?token=sec.ret";

/// A key press posted on account `sid`, signed with `token` at its public URL.
fn signed_by(token: &str, sid: &str) -> Result<(HeaderMap, Vec<(String, String)>), AnyError> {
    let posted = params(&[("Digits", "1"), ("AccountSid", sid)]);
    let signature = expected_twilio_signature(
        token,
        &format!("https://oneuptime.example.com{KEYPAD_URL}"),
        &posted,
    );
    Ok((
        headers(&[
            ("host", "oneuptime.example.com"),
            ("x-forwarded-proto", "https"),
            (TWILIO_SIGNATURE_HEADER, &signature),
        ])?,
        posted,
    ))
}

/// Which account signed a key press, if any.
async fn check(
    accounts: &dyn TwilioAccountSource,
    headers: &HeaderMap,
    posted: &[(String, String)],
    project: Option<&str>,
    public_base_url: Option<&str>,
) -> Result<TwilioSignatureCheck, String> {
    let request = TwilioCallbackRequest {
        callback: TwilioCallback::Keypad,
        about: "on-call notification a",
        project_id: project,
        headers,
        original_url: KEYPAD_URL,
        params: posted,
        public_base_url,
        url_secrets: &[],
    };
    let signed = find_twilio_account_that_signed(accounts, &request).await;
    signed.map_err(|error| error.to_string())
}

fn refused(reason: &str) -> TwilioSignatureCheck {
    TwilioSignatureCheck::Refused(reason.to_string())
}

#[tokio::test]
async fn an_account_signed_a_request_when_its_auth_token_made_the_signature() -> TestResult {
    let sid = account_sid();
    let other_sid = concat!("AC", "fedcba9876543210", "fedcba9876543210").to_string();
    let project_account = signer(&format!(" {sid} "), "project-token");
    let second_project_account = signer(&sid, "second-project-token");
    let server_account = signer(&other_sid, "server-token");
    let accounts = InMemoryTwilioAccounts::new();
    accounts.add_project_account(PROJ, project_account.clone());
    accounts.add_project_account(PROJ, second_project_account.clone());
    accounts.add_project_account(PROJ, signer("AC-another", "x"));
    accounts.set_server_account(Some(server_account.clone()));

    // The project's own config signed it - the second of two on the account too.
    let (signed, posted) = signed_by("project-token", &sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), None).await?,
        TwilioSignatureCheck::Signed(project_account)
    );
    let (signed, posted) = signed_by("second-project-token", &sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), None).await?,
        TwilioSignatureCheck::Signed(second_project_account)
    );
    // The server's own account signed it.
    let (signed, posted) = signed_by("server-token", &other_sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), None).await?,
        TwilioSignatureCheck::Signed(server_account.clone())
    );
    assert_eq!(
        check(&accounts, &signed, &posted, None, None).await?,
        TwilioSignatureCheck::Signed(server_account)
    );

    // Refused, with why: no signature; no account named, or one named twice.
    let posted = params(&[("Digits", "1"), ("AccountSid", &sid)]);
    assert_eq!(
        check(&accounts, &HeaderMap::new(), &posted, Some(PROJ), None).await?,
        refused("It carries no X-Twilio-Signature header: it is not Twilio's, or a proxy on the way dropped the header.")
    );
    let (signed, _) = signed_by("project-token", &sid)?;
    for posted in [
        params(&[("Digits", "1")]),
        params(&[("AccountSid", " ")]),
        params(&[("AccountSid", &sid), ("AccountSid", &sid)]),
    ] {
        assert_eq!(
            check(&accounts, &signed, &posted, Some(PROJ), None).await?,
            refused("It names no Twilio account (no AccountSid): it is not Twilio's, or a proxy on the way changed its body.")
        );
    }
    // An account nothing went out on.
    let unknown = concat!("AC", "1111111111111111", "1111111111111111").to_string();
    let (signed, posted) = signed_by("project-token", &unknown)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), None).await?,
        refused("It names Twilio account AC…1111, which is neither one of the project's Twilio configs nor this server's own Twilio account: nothing it is about went out on that account.")
    );
    assert_eq!(
        check(&accounts, &signed, &posted, None, None).await?,
        refused("It names Twilio account AC…1111, which is not this server's own Twilio account: nothing it is about went out on that account.")
    );
    // A project's account, without the project: only the server's is asked.
    let (signed, posted) = signed_by("project-token", &sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, None, None).await?,
        refused("It names Twilio account AC…cdef, which is not this server's own Twilio account: nothing it is about went out on that account.")
    );
    // A signature none of the account's tokens makes, with the URLs it was checked at, the
    // values of their queries left out.
    let (signed, posted) = signed_by("not-the-token", &sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), None).await?,
        refused("Its X-Twilio-Signature does not match the one Twilio account AC…cdef makes for https://oneuptime.example.com/api/user-notification-log-timeline/call/gather-input/abc?token=…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.")
    );
    let (signed, posted) = signed_by("not-the-token", &other_sid)?;
    assert_eq!(
        check(&accounts, &signed, &posted, Some(PROJ), Some("https://public.example.com")).await?,
        refused("Its X-Twilio-Signature does not match the one Twilio account AC…3210 makes for https://oneuptime.example.com/api/user-notification-log-timeline/call/gather-input/abc?token=… or https://public.example.com/api/user-notification-log-timeline/call/gather-input/abc?token=…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.")
    );
    // A request that names no host, on a server whose address is not set.
    let unaddressed = headers(&[(TWILIO_SIGNATURE_HEADER, "abc=")])?;
    assert_eq!(
        check(&accounts, &unaddressed, &posted, Some(PROJ), None).await?,
        refused("Its X-Twilio-Signature cannot be checked: the request names no host, and this server's HOST is not set.")
    );
    // Accounts that cannot be read are no answer.
    for (project, what) in [(Some(PROJ), "configs"), (None, "settings")] {
        assert_eq!(
            check(&Unreadable, &signed, &posted, project, None).await,
            Err(format!("the {what} cannot be read"))
        );
    }
    Ok(())
}

#[test]
fn a_refused_callback_is_logged_at_most_once_a_minute_for_each_kind() -> TestResult {
    let golden = golden()?;
    let log = TwilioCallbackRefusalLog::default();
    let mut now = at_ten()?;
    for step in list(&golden, "refusalLog")? {
        now += chrono::Duration::milliseconds(step["afterMs"].as_i64().ok_or("no time")?);
        let kind = text(step, "kind")?;
        let callback = match kind {
            "keypad callback" => TwilioCallback::Keypad,
            "SMS status callback" => TwilioCallback::SmsStatus,
            _ => return Err(kind.into()),
        };
        let described = "the keypad callback for on-call notification a";
        let logged = &step["lines"][0];
        let line = logged[1].as_str().ok_or("no line")?.to_string();
        let line = if logged[0] == "warn" {
            RefusalLogLine::OperatorNotice(line)
        } else {
            RefusalLogLine::Counted(line)
        };
        let counted = log.count(callback, described, text(step, "reason")?, now);
        assert_eq!(counted, line, "{step}");
        let not_told = log.kinds.lock().get(&callback).map(|kind| kind.count);
        let expected = step["counts"][kind].as_u64().unwrap_or_default();
        assert_eq!(not_told, Some(expected), "{step}");
    }
    Ok(())
}

/// An SMS's log and the token its status callback's address carries.
const SMS_LOG: &str = "6d1f4f9e-2f5a-4c55-9a51-3b8f0f3c1a42";
const SMS_CALLBACK_TOKEN: &str = "sms-callback-token-0123456789abcdef";

/// A delivery status posted on account `sid`, signed with `token` at the address Twilio was
/// given.
fn status_signed_by(
    token: &str,
    sid: &str,
) -> Result<(HeaderMap, Vec<(String, String)>), AnyError> {
    let posted = params(&[("MessageStatus", "delivered"), ("AccountSid", sid)]);
    let signature = expected_twilio_signature(
        token,
        &format!(
            "https://oneuptime.example.com/notification/sms/status-callback/{SMS_LOG}/{SMS_CALLBACK_TOKEN}"
        ),
        &posted,
    );
    Ok((
        headers(&[
            ("host", "oneuptime.example.com"),
            ("x-forwarded-proto", "https"),
            (TWILIO_SIGNATURE_HEADER, &signature),
        ])?,
        posted,
    ))
}

/// What a refused callback is counted with, and an accepted one: for OneUptime Health, and never
/// with the token of its address.
#[tokio::test]
async fn a_callback_is_counted_for_oneuptime_health_without_its_token() -> TestResult {
    let sid = account_sid();
    let accounts = InMemoryTwilioAccounts::new();
    accounts.add_project_account(PROJ, signer(&sid, "project-token"));
    let cache = Arc::new(LocalCacheBackend::new(256));
    let checks = TwilioCallbackChecks::new(Arc::new(accounts), cache.clone(), cache.clone());
    let url = format!("/api/notification/sms/status-callback/{SMS_LOG}/{SMS_CALLBACK_TOKEN}");
    let about = format!("log {SMS_LOG}");
    let now = at_ten()?;
    let signed_by = async |checks: &TwilioCallbackChecks,
                           callback: TwilioCallback,
                           headers: &HeaderMap,
                           now: DateTime<Utc>| {
        let request = TwilioCallbackRequest {
            callback,
            about: &about,
            project_id: Some(PROJ),
            headers,
            original_url: &url,
            params: &params(&[("MessageStatus", "delivered"), ("AccountSid", &sid)]),
            public_base_url: None,
            url_secrets: &[SMS_CALLBACK_TOKEN],
        };
        checks.signer_of(&request, now).await
    };

    // Signed with a token that is not the account's: refused, and counted with why.
    let (forged, _) = status_signed_by("not-the-token", &sid)?;
    let signer = signed_by(&checks, TwilioCallback::SmsStatus, &forged, now).await?;
    assert_eq!(signer, None);
    // A call's status with no signature at all, refused on its own count.
    let mut unsigned = forged.clone();
    unsigned.remove(TWILIO_SIGNATURE_HEADER);
    let signer = signed_by(&checks, TwilioCallback::CallStatus, &unsigned, now).await?;
    assert_eq!(signer, None);
    // Signed by the project's account, whose secrets are not printed. Whoever asks Twilio for
    // something of the message asks with that account.
    let (signed, _) = status_signed_by("project-token", &sid)?;
    let signer = signed_by(&checks, TwilioCallback::SmsStatus, &signed, now).await?;
    let signer = signer.ok_or("refused")?;
    assert_eq!(
        (signer.account_sid.as_str(), signer.auth_token.as_str()),
        (sid.as_str(), "project-token")
    );

    let refusal = format!(
        "Its X-Twilio-Signature does not match the one Twilio account AC…cdef makes for https://oneuptime.example.com/notification/sms/status-callback/{SMS_LOG}/…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body."
    );
    let unsigned = "It carries no X-Twilio-Signature header: it is not Twilio's, or a proxy on the way dropped the header.";
    let nothing = CountedCallbacks::default();
    for (kind, counted) in [
        (
            "smsStatus",
            CountedCallbacks {
                refused: 1,
                last_refusal: Some(refusal),
                is_one_taken: true,
            },
        ),
        (
            "callStatus",
            CountedCallbacks {
                refused: 1,
                last_refusal: Some(unsigned.to_string()),
                is_one_taken: false,
            },
        ),
        ("callAnsweringMachine", nothing),
        ("keypad", CountedCallbacks::default()),
    ] {
        let read = twilio_callbacks_counted(cache.as_ref(), kind, now).await?;
        assert_eq!(read, counted, "{kind}");
    }

    // One that is taken is written down once a minute.
    let written = async || cache.get("twilio-callbacks-last-accepted-smsStatus").await;
    let first = written().await?;
    let within_the_minute = now + chrono::Duration::seconds(59);
    signed_by(
        &checks,
        TwilioCallback::SmsStatus,
        &signed,
        within_the_minute,
    )
    .await?;
    assert_eq!(written().await?, first);
    let a_minute_on = now + chrono::Duration::minutes(1);
    signed_by(&checks, TwilioCallback::SmsStatus, &signed, a_minute_on).await?;
    let then = json!({ "at": a_minute_on.timestamp_millis(), "reason": null });
    assert_eq!(written().await?, Some(then.to_string()));

    // While the project's accounts cannot be read, the callback is neither signed nor refused:
    // the route asks Twilio to send it again.
    let unreadable = TwilioCallbackChecks::in_process(Arc::new(Unreadable));
    let callback = TwilioCallback::CallAnsweringMachine;
    let signer = signed_by(&unreadable, callback, &signed, now).await;
    assert!(signer.is_err(), "{signer:?}");
    Ok(())
}
