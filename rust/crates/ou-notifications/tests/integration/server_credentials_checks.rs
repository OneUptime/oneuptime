//! Checks of the server's own credentials, which send nothing (#12949; Node's
//! `ServerCredentialsCheck` and `ServerCredentialsChecks`): when one is due, what a channel's
//! entry keeps of it, apart from its sends, and what each provider's answer says - taken,
//! refused in its words, or could not tell - asked of a stand-in for the provider.

use axum::extract::Request;
use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_notifications::credentials_checks::{
    check_telegram, check_twilio, check_whatsapp, is_due, is_refused, with_checked,
    CredentialsCheckOutcome, CredentialsCheckResult, CredentialsCheckTargets,
};
use ou_notifications::messaging_push::WHATSAPP_GRAPH_API_VERSION;
use ou_notifications::sending_health::{
    merge_server_sending_health, ServerSendingChannel, ServerSendingOutcome,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NETWORK_CHECK_HINT: &str =
    "Run the Network check on Admin Health to see whether this server can reach it.";

/// What a stand-in was asked: the path with its query, and the Authorization header.
#[derive(Debug, Clone)]
struct Asked {
    path: String,
    authorization: Option<String>,
}

type Kept = Arc<Mutex<Vec<Asked>>>;

/// A provider that answers every request with `status` and `body`, and keeps what it was asked.
async fn provider(status: u16, body: &str) -> Result<(String, Kept), Box<dyn std::error::Error>> {
    let asked: Kept = Arc::default();
    let kept = Arc::clone(&asked);
    let body = body.to_owned();
    let app = Router::new().fallback(move |request: Request| {
        let kept = Arc::clone(&kept);
        let body = body.clone();
        async move {
            kept.lock().push(Asked {
                path: request
                    .uri()
                    .path_and_query()
                    .map(|path| path.as_str().to_owned())
                    .unwrap_or_default(),
                authorization: request
                    .headers()
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
            });
            (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), body)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), asked))
}

/// An address nothing listens on.
fn nowhere() -> Result<String, Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(format!("http://{}", listener.local_addr()?))
}

fn targets(url: &str) -> CredentialsCheckTargets {
    CredentialsCheckTargets {
        twilio: url.to_owned(),
        telegram: url.to_owned(),
        whatsapp: url.to_owned(),
    }
}

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn entry(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn refused(reason: &str) -> CredentialsCheckOutcome {
    CredentialsCheckOutcome::refused(reason)
}

fn unchecked(reason: &str) -> CredentialsCheckOutcome {
    CredentialsCheckOutcome::unchecked(reason)
}

#[test]
fn a_check_is_due_when_never_made_a_day_after_one_and_an_hour_after_a_refusal() -> TestResult {
    let now = at("2026-12-17T12:00:00.000Z")?;
    let checked = |minutes_ago: i64, more: Value| {
        let mut checked = entry(more);
        checked.insert(
            "credentialsCheckedAt".to_owned(),
            json!(iso(now - Duration::minutes(minutes_ago))),
        );
        checked
    };
    // Never checked, whatever its sends did.
    assert!(is_due(None, now));
    assert!(is_due(
        Some(&entry(
            json!({ "lastSucceededAt": "2026-12-17T11:00:00.000Z" })
        )),
        now
    ));
    // A day, less the hour a check may come late by.
    assert!(!is_due(Some(&checked(23 * 60 - 1, json!({}))), now));
    assert!(is_due(Some(&checked(23 * 60, json!({}))), now));
    // An hour while refused, or while the last check could not tell.
    let problem = json!({ "credentialsProblem": "Twilio error 20003" });
    assert!(!is_due(Some(&checked(59, problem.clone())), now));
    assert!(is_due(Some(&checked(60, problem)), now));
    let unknown = json!({ "credentialsUnchecked": "Twilio could not be reached." });
    assert!(!is_due(Some(&checked(59, unknown.clone())), now));
    assert!(is_due(Some(&checked(60, unknown)), now));
    // A check dated a day ahead is a clock that went back.
    assert!(is_due(Some(&checked(-23 * 60, json!({}))), now));
    assert!(!is_due(Some(&checked(-60, json!({}))), now));
    // A date that cannot be read is no check.
    assert!(is_due(
        Some(&entry(json!({ "credentialsCheckedAt": "yesterday" }))),
        now
    ));
    Ok(())
}

#[test]
fn what_a_check_found_is_kept_apart_from_the_sends() -> TestResult {
    let first = at("2026-12-16T09:00:00.000Z")?;
    let later = at("2026-12-17T09:00:00.000Z")?;
    let sent = entry(json!({
        "status": "working",
        "lastSucceededAt": "2026-12-01T10:00:00.000Z",
    }));

    // Refused: failing since this check, in the provider's words on one line.
    let once = with_checked(&sent, &refused("  Twilio error 20003:\n  refused  "), first);
    assert!(is_refused(&once));
    assert_eq!(once["credentialsProblem"], "Twilio error 20003: refused");
    assert_eq!(once["credentialsFailingSince"], iso(first));
    assert_eq!(once["credentialsCheckedAt"], iso(first));
    // A check is never a send.
    assert_eq!(once["lastSucceededAt"], "2026-12-01T10:00:00.000Z");
    assert_eq!(once["status"], "working");

    // Refused again: still since the first refusal.
    let twice = with_checked(&once, &refused("Still refused."), later);
    assert_eq!(twice["credentialsFailingSince"], iso(first));
    assert_eq!(twice["credentialsCheckedAt"], iso(later));
    assert_eq!(twice["credentialsProblem"], "Still refused.");

    // Could not tell: the refusal found before stands, and why is said.
    let unknown = with_checked(&twice, &unchecked("Twilio could not be reached."), later);
    assert!(is_refused(&unknown));
    assert_eq!(unknown["credentialsProblem"], "Still refused.");
    assert_eq!(
        unknown["credentialsUnchecked"],
        "Twilio could not be reached."
    );

    // Taken: no longer refused, and the sends are as they were.
    let taken = with_checked(&unknown, &CredentialsCheckOutcome::accepted(), later);
    assert!(!is_refused(&taken));
    for key in [
        "credentialsProblem",
        "credentialsFailingSince",
        "credentialsUnchecked",
    ] {
        assert!(taken.get(key).is_none(), "{key}");
    }
    assert_eq!(taken["credentialsCheckedAt"], iso(later));
    assert_eq!(taken["lastSucceededAt"], "2026-12-01T10:00:00.000Z");

    // A reason with nothing in it is Node's; a long one is cut at 500 characters.
    let silent = CredentialsCheckOutcome {
        result: CredentialsCheckResult::Refused,
        reason: Some(" \n ".to_owned()),
    };
    let blank = with_checked(&Map::new(), &silent, first);
    assert_eq!(
        blank["credentialsProblem"],
        "The provider refused the credentials."
    );
    let quiet = CredentialsCheckOutcome {
        result: CredentialsCheckResult::Unchecked,
        reason: None,
    };
    let unanswered = with_checked(&Map::new(), &quiet, first);
    assert_eq!(
        unanswered["credentialsUnchecked"],
        "The provider did not answer."
    );
    let long = with_checked(&Map::new(), &unchecked(&"x".repeat(600)), first);
    assert_eq!(
        long["credentialsUnchecked"].as_str().map(str::len),
        Some(500)
    );
    Ok(())
}

#[test]
fn a_send_that_goes_out_ends_a_refusal_and_nothing_else_of_a_check() {
    let health = json!({
        "sms": {
            "credentialsCheckedAt": "2026-12-17T09:00:00.000Z",
            "credentialsProblem": "Twilio error 20003: Twilio did not accept the account's credentials.",
            "credentialsFailingSince": "2026-12-16T09:00:00.000Z",
            "credentialsUnchecked": "Twilio could not be reached.",
        },
        "call": {
            "credentialsCheckedAt": "2026-12-17T09:00:00.000Z",
            "credentialsUnchecked": "Twilio could not be reached.",
        },
    });
    // A failed send leaves the refusal as it was.
    let failed = merge_server_sending_health(
        Some(health),
        &ServerSendingOutcome::failure(ServerSendingChannel::Sms, "Twilio error 20003", None),
    );
    assert_eq!(
        failed["sms"]["credentialsFailingSince"],
        "2026-12-16T09:00:00.000Z"
    );
    // A send that goes out: the credentials work, and the next check is due at once.
    let sent = merge_server_sending_health(
        Some(failed),
        &ServerSendingOutcome::success(ServerSendingChannel::Sms),
    );
    assert_eq!(sent["sms"]["status"], "working");
    for key in [
        "credentialsCheckedAt",
        "credentialsProblem",
        "credentialsFailingSince",
        "credentialsUnchecked",
    ] {
        assert!(sent["sms"].get(key).is_none(), "{key}");
    }
    // Without a refusal, a send leaves what the last check said.
    let call = merge_server_sending_health(
        Some(sent),
        &ServerSendingOutcome::success(ServerSendingChannel::Call),
    );
    assert_eq!(
        call["call"]["credentialsCheckedAt"],
        "2026-12-17T09:00:00.000Z"
    );
    assert_eq!(
        call["call"]["credentialsUnchecked"],
        "Twilio could not be reached."
    );
}

#[tokio::test]
async fn twilio_is_asked_about_the_account_with_its_own_credentials() -> TestResult {
    let (url, asked) = provider(200, r#"{"sid":"AC123","status":"active"}"#).await?;
    let outcome = check_twilio(&targets(&url), " AC123 ", " twilio-secret ").await;
    assert_eq!(outcome, CredentialsCheckOutcome::accepted());
    let asked = asked.lock().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, "/2010-04-01/Accounts/AC123.json");
    assert_eq!(
        asked[0].authorization,
        Some(format!("Basic {}", STANDARD.encode("AC123:twilio-secret")))
    );

    for (status, body, expected) in [
        (
            200,
            r#"{"status":"suspended"}"#,
            refused("Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it."),
        ),
        (
            200,
            r#"{"status":"closed"}"#,
            refused("Twilio says the account is closed: it sends no SMS and makes no calls."),
        ),
        (
            401,
            r#"{"code":20003,"message":"Authenticate","status":401}"#,
            refused("Twilio error 20003: Twilio did not accept the account's credentials."),
        ),
        (
            403,
            "",
            refused("Twilio did not accept the account's credentials (HTTP 403)."),
        ),
        (
            401,
            r#"{"message":"Call +1 415 555 0100 for help"}"#,
            refused("Twilio did not accept the account's credentials (HTTP 401): Call +1 415 555 0100 for help"),
        ),
        (
            403,
            r#"{"code":"20099","message":"Call +1 415 555 0100 for help"}"#,
            refused("Twilio error 20099: Call [number] for help"),
        ),
        (
            404,
            r#"{"code":20404,"message":"The requested resource was not found"}"#,
            unchecked("Twilio answered the check with HTTP 404: Twilio error 20404: The requested resource was not found"),
        ),
        (503, "busy", unchecked("Twilio answered the check with HTTP 503.")),
    ] {
        let (url, _) = provider(status, body).await?;
        let outcome = check_twilio(&targets(&url), "AC123", "twilio-secret").await;
        assert_eq!(outcome, expected, "HTTP {status} {body}");
    }

    // Not reached: the check could not tell, and says where to look.
    let outcome = check_twilio(&targets(&nowhere()?), "AC123", "twilio-secret").await;
    assert_eq!(outcome.result, CredentialsCheckResult::Unchecked);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("Twilio could not be reached: "),
        "{reason}"
    );
    assert!(reason.ends_with(NETWORK_CHECK_HINT), "{reason}");
    Ok(())
}

#[tokio::test]
async fn telegram_is_asked_who_the_bot_is() -> TestResult {
    let token = "123456:telegram-secret";
    let (url, asked) = provider(200, r#"{"ok":true,"result":{"id":1,"is_bot":true}}"#).await?;
    let outcome = check_telegram(&targets(&url), &format!(" {token} ")).await;
    assert_eq!(outcome, CredentialsCheckOutcome::accepted());
    assert_eq!(asked.lock()[0].path, format!("/bot{token}/getMe"));

    for (status, body, expected) in [
        (
            401,
            r#"{"ok":false,"error_code":401,"description":"Unauthorized"}"#,
            refused("Telegram did not accept the bot token: HTTP 401 (Unauthorized)."),
        ),
        (
            404,
            r#"{"ok":false,"description":"Not Found"}"#,
            refused("Telegram did not accept the bot token: HTTP 404 (Not Found)."),
        ),
        (
            200,
            r#"{"ok":false}"#,
            unchecked("Telegram answered the check with HTTP 200."),
        ),
        (
            502,
            "",
            unchecked("Telegram answered the check with HTTP 502."),
        ),
        // The bot token never stays in what is kept.
        (
            500,
            r#"{"ok":false,"description":"bot 123456:telegram-secret broke"}"#,
            unchecked("Telegram answered the check with HTTP 500: bot [redacted] broke."),
        ),
    ] {
        let (url, _) = provider(status, body).await?;
        assert_eq!(
            check_telegram(&targets(&url), token).await,
            expected,
            "HTTP {status} {body}"
        );
    }

    let outcome = check_telegram(&targets(&nowhere()?), token).await;
    assert_eq!(outcome.result, CredentialsCheckResult::Unchecked);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("Telegram could not be reached: "),
        "{reason}"
    );
    assert!(reason.ends_with(NETWORK_CHECK_HINT), "{reason}");
    assert!(!reason.contains("telegram-secret"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn whatsapp_is_asked_about_the_number_its_messages_go_out_from() -> TestResult {
    let (url, asked) = provider(200, r#"{"id":"1065"}"#).await?;
    let outcome = check_whatsapp(&targets(&url), " meta-secret ", " 1065 ").await;
    assert_eq!(outcome, CredentialsCheckOutcome::accepted());
    let asked = asked.lock().clone();
    assert_eq!(
        asked[0].path,
        format!("/{WHATSAPP_GRAPH_API_VERSION}/1065?fields=id")
    );
    assert_eq!(
        asked[0].authorization.as_deref(),
        Some("Bearer meta-secret")
    );

    for (status, body, expected) in [
        (
            401,
            r#"{"error":{"message":"Invalid OAuth access token.","type":"OAuthException","code":190}}"#,
            refused("Meta error 190: Meta did not accept the WhatsApp access token."),
        ),
        (
            400,
            r#"{"error":{"message":"Session has expired","code":102}}"#,
            refused("Session has expired (Meta error 102)"),
        ),
        (
            400,
            r#"{"error":{"message":"Blocked","code":"131031"}}"#,
            refused("Meta error 131031: Meta has locked the WhatsApp Business account."),
        ),
        (401, r#"{"error":{"message":"No."}}"#, refused("No.")),
        // A token that may send but not read the number, or Meta asking to slow down, says
        // nothing of whether messages go out.
        (
            400,
            r#"{"error":{"message":"Unsupported get request.","code":100}}"#,
            unchecked("Meta answered the check with HTTP 400: Unsupported get request. (Meta error 100)"),
        ),
        (
            429,
            r#"{"error":{"message":"Slow down","code":130429}}"#,
            unchecked("Meta answered the check with HTTP 429: Meta error 130429: Meta asked the account to send fewer messages."),
        ),
        (
            500,
            "",
            unchecked("Meta answered the check with HTTP 500: Meta did not say why."),
        ),
        (
            500,
            r#"{"error":{"message":"meta-secret is not allowed","code":1}}"#,
            unchecked("Meta answered the check with HTTP 500: [redacted] is not allowed (Meta error 1)"),
        ),
    ] {
        let (url, _) = provider(status, body).await?;
        assert_eq!(
            check_whatsapp(&targets(&url), "meta-secret", "1065").await,
            expected,
            "HTTP {status} {body}"
        );
    }

    let outcome = check_whatsapp(&targets(&nowhere()?), "meta-secret", "1065").await;
    assert_eq!(outcome.result, CredentialsCheckResult::Unchecked);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("WhatsApp could not be reached: "),
        "{reason}"
    );
    assert!(reason.ends_with(NETWORK_CHECK_HINT), "{reason}");
    Ok(())
}
