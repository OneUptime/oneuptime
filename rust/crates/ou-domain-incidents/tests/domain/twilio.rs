//! Whether a request is Twilio's, and the log of the callbacks refused (`twilio.rs`), pinned
//! to what Node's `TwilioWebhookSignature`, twilio-node's `validateRequest` (with `url-parse`)
//! and `TwilioCallbackRefusalLog` do: `fixtures/golden_call_keypad.json` holds what they gave.

use crate::common::{at, AnyError, TestResult, PROJ};
use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_domain_incidents::state::DomainError;
use ou_domain_incidents::twilio::{
    describe_twilio_account_sid, describe_twilio_webhook_url, expected_twilio_signature,
    find_twilio_account_that_signed, is_signed_with_auth_token, twilio_public_path,
    twilio_signature, twilio_url_variants, twilio_webhook_urls, InMemoryTwilioAccounts,
    TwilioAccount, TwilioAccountSource, TwilioCallbackHealth, TwilioCallbackKey,
    TwilioCallbackRefusalLog, TwilioSignatureCheck, TwilioStatusCallbackSignatures,
    TwilioWebhookRequest, KEYPAD_CALLBACK, TWILIO_SIGNATURE_HEADER,
};
use ou_notifications::router::{
    TwilioStatusCallback, TwilioStatusCallbackChecks, TwilioStatusCallbackRequest,
};
use serde_json::Value;
use std::sync::Arc;

/// What the Node code gave.
pub fn golden() -> Result<Value, AnyError> {
    Ok(serde_json::from_str(include_str!(
        "../../fixtures/golden_call_keypad.json"
    ))?)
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
        let request = TwilioWebhookRequest {
            headers: &headers,
            original_url: text(case, "url")?,
            params: &[],
            public_base_url: Some("https://oneuptime.example.com"),
        };
        let expected: Vec<&str> = list(case, "urls")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(twilio_webhook_urls(&request), expected, "{case}");
    }
    // The path is the one the request came to, whatever a header says of it.
    let request = TwilioWebhookRequest {
        headers: &headers(&[
            ("host", "oneuptime.example.com"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-uri", "/api/another"),
        ])?,
        original_url: KEYPAD_URL,
        params: &[],
        public_base_url: None,
    };
    let expected = [format!("https://oneuptime.example.com{KEYPAD_URL}")];
    assert_eq!(twilio_webhook_urls(&request), expected);
    assert_eq!(twilio_public_path("/api/notification"), "/notification");
    assert_eq!(
        twilio_public_path("/api/notificationx"),
        "/api/notificationx"
    );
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
    let account = TwilioAccount {
        account_sid: sid.clone(),
        auth_token: "auth-token-fixture".to_string(),
    };
    let debug = format!("{account:?}");
    assert_eq!(
        debug,
        "TwilioAccount { account_sid: \"Twilio account AC…cdef\", .. }"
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
    async fn project_accounts(&self, _project_id: &str) -> Result<Vec<TwilioAccount>, DomainError> {
        Err(DomainError::Internal(
            "the configs cannot be read".to_string(),
        ))
    }

    async fn server_account(&self) -> Result<Option<TwilioAccount>, DomainError> {
        Err(DomainError::Internal(
            "the settings cannot be read".to_string(),
        ))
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
) -> Result<TwilioSignatureCheck, DomainError> {
    let request = TwilioWebhookRequest {
        headers,
        original_url: KEYPAD_URL,
        params: posted,
        public_base_url,
    };
    find_twilio_account_that_signed(accounts, &request, project).await
}

fn refused(reason: &str) -> TwilioSignatureCheck {
    TwilioSignatureCheck::Refused(reason.to_string())
}

#[tokio::test]
async fn an_account_signed_a_request_when_its_auth_token_made_the_signature() -> TestResult {
    let sid = account_sid();
    let other_sid = concat!("AC", "fedcba9876543210", "fedcba9876543210").to_string();
    let project_account = TwilioAccount {
        account_sid: format!(" {sid} "),
        auth_token: "project-token".to_string(),
    };
    let second_project_account = TwilioAccount {
        account_sid: sid.clone(),
        auth_token: "second-project-token".to_string(),
    };
    let server_account = TwilioAccount {
        account_sid: other_sid.clone(),
        auth_token: "server-token".to_string(),
    };
    let accounts = InMemoryTwilioAccounts::new();
    accounts.add_project_account(PROJ, project_account.clone());
    accounts.add_project_account(PROJ, second_project_account.clone());
    accounts.add_project_account(
        PROJ,
        TwilioAccount {
            account_sid: "AC-another".to_string(),
            auth_token: "x".to_string(),
        },
    );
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
            Err(DomainError::Internal(format!("the {what} cannot be read")))
        );
    }
    Ok(())
}

#[test]
fn a_refused_callback_is_logged_at_most_once_a_minute_for_each_kind() -> TestResult {
    let golden = golden()?;
    let log = TwilioCallbackRefusalLog::default();
    let mut now = at(2026, 6, 1, 10, 0)?;
    for step in list(&golden, "refusalLog")? {
        now += Duration::milliseconds(step["afterMs"].as_i64().ok_or("no time")?);
        let kind = text(step, "kind")?;
        let line = log.record(
            kind,
            "the keypad callback for on-call notification a",
            text(step, "reason")?,
            now,
        );
        let logged = &step["lines"][0];
        assert_eq!(line.line, logged[1].as_str().ok_or("no line")?, "{step}");
        assert_eq!(line.is_operator_notice, logged[0] == "warn", "{step}");
        assert_eq!(
            log.unlogged_count(kind),
            step["counts"][kind].as_u64().unwrap_or_default(),
            "{step}"
        );
    }
    assert_eq!(log.unlogged_count(KEYPAD_CALLBACK), 0);
    assert_eq!(log.unlogged_count("never refused"), 0);
    Ok(())
}

/// An SMS's log and the token its status callback's address carries.
const SMS_LOG: &str = "6d1f4f9e-2f5a-4c55-9a51-3b8f0f3c1a42";
const SMS_CALLBACK_TOKEN: &str = "sms-callback-token-0123456789abcdef";

/// The SMS's status callback, as the ingress hands it to the server.
fn sms_status_callback_url() -> String {
    format!("/api/notification/sms/status-callback/{SMS_LOG}/{SMS_CALLBACK_TOKEN}")
}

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

/// A callback of `callback`'s kind about the SMS, as it reached the server.
fn status_callback<'a>(
    callback: TwilioStatusCallback,
    url: &'a str,
    headers: &'a HeaderMap,
    posted: &'a [(String, String)],
) -> TwilioStatusCallbackRequest<'a> {
    TwilioStatusCallbackRequest {
        callback,
        log_id: SMS_LOG,
        project_id: Some(PROJ),
        headers,
        original_url: url,
        params: posted,
        url_secrets: &[SMS_CALLBACK_TOKEN],
    }
}

#[tokio::test]
async fn a_status_callback_refused_is_counted_for_oneuptime_health_without_its_token() -> TestResult
{
    let sid = account_sid();
    let accounts = InMemoryTwilioAccounts::new();
    accounts.add_project_account(
        PROJ,
        TwilioAccount {
            account_sid: sid.clone(),
            auth_token: "project-token".to_string(),
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(256));
    let checks = TwilioStatusCallbackSignatures::new(Arc::new(accounts), None)
        .with_cache(cache.clone(), cache.clone());
    let url = sms_status_callback_url();

    // Signed with a token that is not the account's: refused, and counted with why.
    let (forged, posted) = status_signed_by("not-the-token", &sid)?;
    let signer = checks.signed_by(status_callback(
        TwilioStatusCallback::SmsStatus,
        &url,
        &forged,
        &posted,
    ));
    assert_eq!(signer.await?, None);
    // A call's status with no signature at all, refused on its own count.
    let mut unsigned = forged.clone();
    unsigned.remove(TWILIO_SIGNATURE_HEADER);
    let signer = checks.signed_by(status_callback(
        TwilioStatusCallback::CallStatus,
        &url,
        &unsigned,
        &posted,
    ));
    assert_eq!(signer.await?, None);
    // Signed by the project's account: accepted, and counted as arriving. Whoever asks Twilio for
    // something of the message asks with that account.
    let (signed, posted) = status_signed_by("project-token", &sid)?;
    let signer = checks.signed_by(status_callback(
        TwilioStatusCallback::SmsStatus,
        &url,
        &signed,
        &posted,
    ));
    let signer = signer.await?.ok_or("refused")?;
    assert_eq!(
        (signer.account_sid.as_str(), signer.auth_token.as_str()),
        (sid.as_str(), "project-token")
    );
    let shown = format!("{signer:?}");
    assert!(!shown.contains(&sid) && !shown.contains("project-token"));

    // Read back from the cache, where OneUptime Health reads every App server's counts.
    let readings = TwilioCallbackHealth::new()
        .snapshot(Utc::now(), Some(cache.as_ref()))
        .await;
    let sms = readings
        .get(&TwilioCallbackKey::SmsStatus)
        .ok_or("no SMS status reading")?;
    assert_eq!(sms.refused_count, 1);
    // The reason names where the signature was checked, the log's token left out.
    let reason = sms.last_refused_reason.as_deref().ok_or("no reason")?;
    assert_eq!(
        reason,
        format!(
            "Its X-Twilio-Signature does not match the one Twilio account AC…cdef makes for https://oneuptime.example.com/notification/sms/status-callback/{SMS_LOG}/…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body."
        )
    );
    assert!(!reason.contains(SMS_CALLBACK_TOKEN));
    assert!(sms.last_refused_at.is_some());
    assert!(sms.last_accepted_at.is_some());
    let call = readings
        .get(&TwilioCallbackKey::CallStatus)
        .ok_or("no call status reading")?;
    assert_eq!(call.refused_count, 1);
    assert_eq!(
        call.last_refused_reason.as_deref(),
        Some("It carries no X-Twilio-Signature header: it is not Twilio's, or a proxy on the way dropped the header.")
    );
    assert_eq!(call.last_accepted_at, None);
    for untouched in [
        TwilioCallbackKey::CallAnsweringMachine,
        TwilioCallbackKey::Keypad,
    ] {
        let reading = readings.get(&untouched).ok_or("no reading")?;
        assert_eq!(reading.refused_count, 0, "{untouched:?}");
        assert_eq!(reading.last_accepted_at, None, "{untouched:?}");
    }
    // Each refusal was logged as the first of its kind: a warning, none left to count.
    assert_eq!(checks.unlogged_refusals(TwilioStatusCallback::SmsStatus), 0);
    assert_eq!(
        checks.unlogged_refusals(TwilioStatusCallback::CallStatus),
        0
    );

    // When the project's Twilio configs cannot be read, the callback is neither signed nor
    // refused: the route asks Twilio to send it again.
    let unreadable = TwilioStatusCallbackSignatures::new(Arc::new(Unreadable), None);
    assert!(unreadable
        .signed_by(status_callback(
            TwilioStatusCallback::CallAnsweringMachine,
            &url,
            &signed,
            &posted
        ))
        .await
        .is_err());
    assert_eq!(
        TwilioStatusCallbackSignatures::key_of(TwilioStatusCallback::CallAnsweringMachine),
        TwilioCallbackKey::CallAnsweringMachine
    );
    Ok(())
}
