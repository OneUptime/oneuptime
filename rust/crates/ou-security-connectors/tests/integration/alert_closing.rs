//! Closing Google SecOps alerts when their OneUptime case closes (`GoogleSecOpsAlertCloser.test.ts`):
//! the feedback a verdict reads as, the request the Chronicle API's `legacyUpdateAlert` gets, and
//! what every answer leads to - a closed alert, one that is not an alert there, one refused, a key
//! that may not update alerts, a rate limit or an outage tried again, and a verdict Google might
//! spell differently sent once more without it.
use crate::google_account::{ServiceAccount, ACCOUNT, TOKEN_URI};
use async_trait::async_trait;
use ou_security::log_parsers::js::js_len;
use ou_security_connectors::alert_closing::{
    close_alerts, closes_alerts_in, source_alert_closing_comment, Pause, Sleep,
    SourceAlertCloseResult, SourceAlertClosing, SOURCE_ALERTS_PER_CLOSE_LIMIT,
    SOURCE_ALERT_COMMENT_MAX_LENGTH,
};
use ou_security_connectors::google_secops::closer::{
    describe_google_secops_close_failure, google_secops_closing_feedback, GOOGLE_SECOPS_CLOSES_FOR,
    GOOGLE_SECOPS_CLOSE_RETRY_DELAYS,
};
use ou_security_connectors::testing::{answer, json_of, timed_out, FakeApi};
use ou_security_connectors::{
    ConnectorSettings, HttpRequest, HttpResponse, Provider, TransportError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const INSTANCE: &str =
    "projects/acme-security/locations/us/instances/3f0c8b2a-9d1e-4c7b-8a6f-5e4d3c2b1a09";
const UPDATE_ALERT_URL: &str = "https://us-chronicle.googleapis.com/v1alpha/projects/acme-security/locations/us/instances/3f0c8b2a-9d1e-4c7b-8a6f-5e4d3c2b1a09/legacy:legacyUpdateAlert";

fn closing() -> SourceAlertClosing {
    SourceAlertClosing {
        verdict: "True Positive".into(),
        closing_note: "Phished credentials; account reset.".into(),
        case_label: "CASE-42".into(),
        case_url: "https://oneuptime.example.com/dashboard/p/security-events/cases/c".into(),
    }
}

fn with_verdict(verdict: &str) -> SourceAlertClosing {
    SourceAlertClosing {
        verdict: verdict.into(),
        ..closing()
    }
}

/// Notes the pauses it is asked for, and waits none.
#[derive(Default)]
struct Pauses(Mutex<Vec<Duration>>);

#[async_trait]
impl Pause for Pauses {
    async fn pause(&self, delay: Duration) {
        self.0.lock().push(delay);
    }
}

/// A Chronicle whose `legacyUpdateAlert` answers as `update` says - told the update's body and
/// how many it was asked before - and Google's token endpoint, which mints `token-1`, `token-2`...
struct Chronicle {
    api: Arc<FakeApi>,
    tokens: Arc<Mutex<usize>>,
    account: ServiceAccount,
}

type Update = dyn Fn(&Value, usize) -> Result<HttpResponse, TransportError> + Send + Sync;

fn chronicle(update: Box<Update>) -> Outcome<Chronicle> {
    let tokens = Arc::new(Mutex::new(0_usize));
    let minted = Arc::clone(&tokens);
    let api = FakeApi::new(move |request: &HttpRequest, before| {
        if request.url == TOKEN_URI {
            let mut count = minted.lock();
            *count += 1;
            return Ok(answer(
                200,
                &json!({ "access_token": format!("token-{count}"), "expires_in": 3600 }),
            ));
        }
        if request.url != UPDATE_ALERT_URL {
            return Ok(answer(404, &json!({})));
        }
        update(&json_of(request), before)
    });
    Ok(Chronicle {
        api,
        tokens,
        account: ServiceAccount::new()?,
    })
}

fn ok() -> Box<Update> {
    Box::new(|_, _| Ok(answer(200, &json!({}))))
}

fn google_error(status: u16, message: &str) -> HttpResponse {
    answer(
        status,
        &json!({ "error": { "code": status, "message": message, "status": "FAILED_PRECONDITION" } }),
    )
}

impl Chronicle {
    fn settings(&self) -> ConnectorSettings {
        let members = |value: Value| value.as_object().cloned().unwrap_or_default();
        ConnectorSettings {
            provider: Provider::GoogleSecOps,
            config: members(json!({ "region": "us", "instanceResourceName": INSTANCE })),
            secrets: members(json!({ "serviceAccountJson": self.account.json })),
            alerting_only: true,
            blocking: None,
        }
    }

    async fn close(&self, ids: &[&str], pauses: &Pauses) -> Outcome<SourceAlertCloseResult> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        let api: Arc<dyn ou_security_connectors::ConnectorTransport> = self.api.clone();
        close_alerts(&self.settings(), &ids, &closing(), api, pauses)
            .await?
            .ok_or_else(|| "no closer".into())
    }

    fn updates(&self) -> Vec<HttpRequest> {
        self.api
            .requests()
            .into_iter()
            .filter(|request| request.url == UPDATE_ALERT_URL)
            .collect()
    }

    fn alert_ids(&self) -> Vec<String> {
        self.updates()
            .iter()
            .map(|request| {
                json_of(request)["alertId"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect()
    }

    fn tokens(&self) -> usize {
        *self.tokens.lock()
    }
}

// ---------- the feedback a closed case gives its alerts ----------

#[test]
fn each_verdict_as_googles_reason_and_verdict() {
    assert_eq!(
        google_secops_closing_feedback(&closing(), true),
        json!({
            "status": "CLOSED",
            "comment": source_alert_closing_comment(&closing()),
            "reason": "REASON_MALICIOUS",
            "verdict": "TRUE_POSITIVE",
        })
    );
    let false_positive = with_verdict("False Positive");
    assert_eq!(
        google_secops_closing_feedback(&false_positive, true),
        json!({
            "status": "CLOSED",
            "comment": source_alert_closing_comment(&false_positive),
            "reason": "REASON_NOT_MALICIOUS",
            "verdict": "FALSE_POSITIVE",
        })
    );
    // A real detection of harmless activity: not malicious, no verdict either way.
    let benign = google_secops_closing_feedback(&with_verdict("Benign Positive"), true);
    assert_eq!(
        (&benign["status"], &benign["reason"], benign.get("verdict")),
        (&json!("CLOSED"), &json!("REASON_NOT_MALICIOUS"), None)
    );
    // Undetermined says nothing about either.
    let undetermined = google_secops_closing_feedback(&with_verdict("Undetermined"), true);
    assert_eq!(
        (undetermined.get("reason"), undetermined.get("verdict")),
        (None, None)
    );
}

#[test]
fn without_the_verdict_when_asked() {
    assert_eq!(
        google_secops_closing_feedback(&closing(), false),
        json!({
            "status": "CLOSED",
            "comment": source_alert_closing_comment(&closing()),
            "reason": "REASON_MALICIOUS",
        })
    );
}

#[test]
fn the_comment_says_where_it_was_closed_the_verdict_the_note_and_the_way_back() {
    assert_eq!(
        source_alert_closing_comment(&closing()),
        "Closed in OneUptime with CASE-42 as True Positive. Phished credentials; account reset. https://oneuptime.example.com/dashboard/p/security-events/cases/c"
    );
    assert_eq!(
        source_alert_closing_comment(&SourceAlertClosing {
            closing_note: "  ".into(),
            case_label: String::new(),
            case_url: String::new(),
            ..closing()
        }),
        "Closed in OneUptime with its security case as True Positive."
    );
}

#[test]
fn a_long_note_is_cut_so_the_comment_keeps_its_link() {
    let comment = source_alert_closing_comment(&SourceAlertClosing {
        closing_note: "x".repeat(5000),
        ..closing()
    });
    assert!(js_len(&comment) <= SOURCE_ALERT_COMMENT_MAX_LENGTH);
    assert!(comment.ends_with(&closing().case_url));
    assert!(comment.contains('…'));
}

// ---------- closing Google SecOps' alerts ----------

#[tokio::test]
async fn is_the_closer_for_google_secops_and_only_it() -> Outcome {
    let closers: Vec<Provider> = Provider::ALL
        .into_iter()
        .filter(|provider| closes_alerts_in(*provider))
        .collect();
    assert_eq!(closers, [Provider::GoogleSecOps]);
    let fake = chronicle(ok())?;
    let okta = ConnectorSettings {
        provider: Provider::OktaSystemLog,
        ..fake.settings()
    };
    let api: Arc<dyn ou_security_connectors::ConnectorTransport> = fake.api.clone();
    let closed = close_alerts(
        &okta,
        &["de_1".to_string()],
        &closing(),
        api,
        &Pauses::default(),
    )
    .await?;
    assert_eq!(closed, None);
    assert!(fake.api.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn closes_each_alert_through_legacy_update_alert_with_a_bearer_token() -> Outcome {
    let fake = chronicle(ok())?;
    let result = fake
        .close(&["de_1111", "de_2222"], &Pauses::default())
        .await?;
    assert_eq!(
        result,
        SourceAlertCloseResult {
            closed: 2,
            ..SourceAlertCloseResult::default()
        }
    );
    assert_eq!(fake.tokens(), 1);
    let updates = fake.updates();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].method.as_str(), "POST");
    assert_eq!(
        updates[0].header_value("Authorization"),
        Some("Bearer token-1")
    );
    assert_eq!(
        json_of(&updates[0]),
        json!({ "alertId": "de_1111", "feedback": google_secops_closing_feedback(&closing(), true) })
    );
    assert_eq!(fake.alert_ids(), ["de_1111", "de_2222"]);
    // Signed in as the pasted key's account.
    let sign_in = fake
        .api
        .requests()
        .into_iter()
        .find(|request| request.url == TOKEN_URI)
        .ok_or("no sign-in")?;
    assert_eq!(
        fake.account
            .claims(&sign_in)
            .map(|claims| claims["iss"].clone()),
        Some(json!(ACCOUNT))
    );
    Ok(())
}

#[tokio::test]
async fn each_alert_once_trimmed_and_none_left_out() -> Outcome {
    let fake = chronicle(ok())?;
    let many: Vec<String> = (0..SOURCE_ALERTS_PER_CLOSE_LIMIT + 50)
        .map(|index| format!("de_{index}"))
        .collect();
    let mut ids: Vec<&str> = vec![" de_a ", "de_a", ""];
    ids.extend(many.iter().map(String::as_str));
    fake.close(&ids, &Pauses::default()).await?;
    assert_eq!(fake.updates().len(), 1 + many.len());
    assert_eq!(fake.alert_ids()[0], "de_a");

    let none = chronicle(ok())?;
    assert_eq!(none.close(&["", "  "], &Pauses::default()).await?.closed, 0);
    assert!(none.api.requests().is_empty());
    assert_eq!(none.tokens(), 0);
    Ok(())
}

#[tokio::test]
async fn an_alert_google_secops_does_not_have_is_not_an_alert_there_and_the_rest_carry_on(
) -> Outcome {
    let fake = chronicle(Box::new(|body, _| {
        Ok(if body["alertId"] == "de_rule_only" {
            google_error(404, "alert not found")
        } else {
            answer(200, &json!({}))
        })
    }))?;
    let result = fake
        .close(&["de_rule_only", "de_2"], &Pauses::default())
        .await?;
    assert_eq!(
        (result.closed, result.not_found, result.failure.as_str()),
        (1, 1, "")
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_alert_is_sent_once_more_without_the_verdict_before_it_is_given_up_on() -> Outcome
{
    let fake = chronicle(Box::new(|body, _| {
        Ok(if body["alertId"] == "de_stubborn" {
            google_error(400, "invalid argument")
        } else if body["feedback"].get("verdict").is_some() {
            google_error(400, "Invalid value at 'feedback.verdict'")
        } else {
            answer(200, &json!({}))
        })
    }))?;
    let result = fake
        .close(&["de_1", "de_stubborn"], &Pauses::default())
        .await?;
    assert_eq!(
        (result.closed, result.refused, result.failure.as_str()),
        (1, 1, "")
    );
    // de_1: with, then without the verdict; de_stubborn: the same, refused both times.
    let verdicts: Vec<bool> = fake
        .updates()
        .iter()
        .map(|request| json_of(request)["feedback"].get("verdict").is_some())
        .collect();
    assert_eq!(verdicts, [true, false, true, false]);
    Ok(())
}

#[tokio::test]
async fn a_key_that_may_not_update_alerts_stops_the_closing_saying_which_role_to_grant() -> Outcome
{
    let fake = chronicle(Box::new(|_, _| Ok(google_error(403, "permission denied"))))?;
    let result = fake
        .close(&["de_1", "de_2", "de_3"], &Pauses::default())
        .await?;
    assert_eq!(
        (result.closed, result.not_tried, result.retryable),
        (0, 3, false)
    );
    assert!(result.failure.contains("HTTP 403"), "{}", result.failure);
    assert!(
        result.failure.contains("Chronicle API Editor"),
        "{}",
        result.failure
    );
    assert_eq!(fake.updates().len(), 1);
    assert!(!result.failure.contains(&fake.account.private_key[30..60]));
    Ok(())
}

#[tokio::test]
async fn a_rate_limit_is_tried_twice_more_after_a_pause_then_left_for_later() -> Outcome {
    let fake = chronicle(Box::new(|_, _| Ok(google_error(429, "quota"))))?;
    let pauses = Pauses::default();
    let result = fake.close(&["de_1", "de_2"], &pauses).await?;
    assert_eq!(fake.updates().len(), 3);
    assert_eq!(*pauses.0.lock(), GOOGLE_SECOPS_CLOSE_RETRY_DELAYS);
    assert_eq!(
        (result.closed, result.not_tried, result.retryable),
        (0, 2, true)
    );
    assert!(result.failure.contains("HTTP 429"), "{}", result.failure);
    Ok(())
}

#[tokio::test]
async fn a_server_error_that_passes_is_closed_on_the_next_try() -> Outcome {
    let fake = chronicle(Box::new(|_, before| {
        Ok(if before == 0 {
            answer(503, &json!("unavailable"))
        } else {
            answer(200, &json!({}))
        })
    }))?;
    assert_eq!(fake.close(&["de_1"], &Pauses::default()).await?.closed, 1);
    assert_eq!(fake.updates().len(), 2);
    Ok(())
}

/// A closing that takes long ends before its job's time is over, and says how many alerts it
/// leaves to the next one (#18738).
#[tokio::test(start_paused = true)]
async fn a_closing_that_takes_long_leaves_the_rest_to_the_next_one() -> Outcome {
    // Each alert is closed on its second try, a second after the first.
    let fake = chronicle(Box::new(|_, before| {
        Ok(if before % 2 == 0 {
            answer(503, &json!("unavailable"))
        } else {
            answer(200, &json!({}))
        })
    }))?;
    let in_time = usize::try_from(GOOGLE_SECOPS_CLOSES_FOR.as_secs())?;
    let ids: Vec<String> = (0..in_time + 10)
        .map(|index| format!("de_{index}"))
        .collect();
    let api: Arc<dyn ou_security_connectors::ConnectorTransport> = fake.api.clone();
    let result = close_alerts(&fake.settings(), &ids, &closing(), api, &Sleep)
        .await?
        .ok_or("no closer")?;
    assert_eq!(
        result,
        SourceAlertCloseResult {
            closed: in_time,
            not_tried: 10,
            ..SourceAlertCloseResult::default()
        }
    );
    Ok(())
}

#[tokio::test]
async fn no_answer_at_all_is_tried_again_then_left_for_later() -> Outcome {
    let fake = chronicle(Box::new(|_, _| Err(timed_out())))?;
    let result = fake.close(&["de_1", "de_2"], &Pauses::default()).await?;
    assert_eq!(
        result,
        SourceAlertCloseResult {
            not_tried: 2,
            failure: "Could not reach Google SecOps.".into(),
            retryable: true,
            ..SourceAlertCloseResult::default()
        }
    );
    assert_eq!(fake.updates().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_refused_token_is_minted_again_once() -> Outcome {
    let fake = chronicle(Box::new(|_, before| {
        Ok(if before == 0 {
            answer(401, &json!({}))
        } else {
            answer(200, &json!({}))
        })
    }))?;
    assert_eq!(fake.close(&["de_1"], &Pauses::default()).await?.closed, 1);
    assert_eq!(fake.tokens(), 2);
    assert_eq!(
        fake.updates()[1].header_value("Authorization"),
        Some("Bearer token-2")
    );
    Ok(())
}

#[test]
fn every_failure_says_what_to_fix() {
    assert!(describe_google_secops_close_failure(401, "").contains("revoked"));
    assert_eq!(
        describe_google_secops_close_failure(500, "boom"),
        "Google SecOps did not close the alert (HTTP 500). boom"
    );
}
