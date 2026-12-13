//! Whether a request is Twilio's, and the log of the callbacks refused (`twilio.rs`), pinned
//! to what Node's `TwilioWebhookSignature`, twilio-node's `validateRequest` (with `url-parse`)
//! and `TwilioCallbackRefusalLog` do: `fixtures/golden_call_keypad.json` holds what they gave.

use crate::common::{at, AnyError, TestResult, PROJ};
use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use chrono::Duration;
use ou_domain_incidents::state::DomainError;
use ou_domain_incidents::twilio::{
    describe_twilio_account_sid, describe_twilio_webhook_url, expected_twilio_signature,
    find_twilio_account_that_signed, is_signed_with_auth_token, twilio_public_path,
    twilio_signature, twilio_url_variants, twilio_webhook_urls, InMemoryTwilioAccounts,
    TwilioAccount, TwilioAccountSource, TwilioCallbackRefusalLog, TwilioSignatureCheck,
    TwilioWebhookRequest, KEYPAD_CALLBACK, TWILIO_SIGNATURE_HEADER,
};
use serde_json::Value;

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

/// A source of accounts whose project configs cannot be read.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl TwilioAccountSource for Unreadable {
    async fn project_accounts(&self, _project_id: &str) -> Result<Vec<TwilioAccount>, DomainError> {
        Err(DomainError::Internal(
            "the configs cannot be read".to_string(),
        ))
    }

    async fn server_account(&self) -> Option<TwilioAccount> {
        None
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
    // Configs that cannot be read are no answer.
    assert_eq!(
        check(&Unreadable, &signed, &posted, Some(PROJ), None).await,
        Err(DomainError::Internal(
            "the configs cannot be read".to_string()
        ))
    );
    assert_eq!(Unreadable.server_account().await, None);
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
