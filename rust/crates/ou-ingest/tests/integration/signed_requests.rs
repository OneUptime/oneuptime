//! Which signed requests the incoming request endpoint takes, and how often: those that GitHub,
//! Stripe, Slack and a project's own senders sign, each once, and at the time it was signed when
//! its signature tells that.

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::auth::MemoryJobEnqueuer;
use ou_ingest::monitor_ingest::{
    self, IncomingRequestMonitorPolicy, MonitorIngestState,
    INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE, INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE,
    INCOMING_REQUEST_SIGNATURE_NOT_CHECKED_MESSAGE, INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE,
};
use ou_monitor::incoming_signature::{sign, signed_payload, SignatureScheme};
use ou_runtime::testing::OtherWork;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const KEY: &str = "signed-key";

/// The project's own secret, GitHub's, Stripe's and Slack's.
fn secrets() -> Vec<String> {
    ["own", "github", "stripe", "slack"]
        .map(|sender| format!("secret-of-{sender}"))
        .to_vec()
}

/// A monitor whose project requires one of `secrets`.
fn endpoint(secrets: Vec<String>) -> (axum::Router, Arc<MemoryJobEnqueuer>) {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "signed-monitor".to_string(),
        secret_key: KEY.to_string(),
        require_secret: true,
        project_secrets: secrets,
    });
    (monitor_ingest::router(state), jobs)
}

/// What the endpoint answers a request with these headers and this body.
async fn answer(
    app: &axum::Router,
    headers: &[(&str, String)],
    body: impl Into<Body>,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/incoming-request/{KEY}"));
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    let response = app.clone().oneshot(request.body(body.into())?).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

fn refused(why: &str) -> (StatusCode, Value) {
    (StatusCode::UNAUTHORIZED, json!({ "error": why }))
}

fn taken() -> (StatusCode, Value) {
    (StatusCode::OK, json!({}))
}

/// The digest of a signature as it stands in its header, after the last `=`.
fn digest(signature: &str) -> &str {
    signature.rsplit('=').next().unwrap_or_default()
}

const TIMED: [SignatureScheme; 3] = [
    SignatureScheme::OneUptime,
    SignatureScheme::Stripe,
    SignatureScheme::Slack,
];

/// Whatever header it comes in.
#[tokio::test]
async fn a_signature_made_with_a_time_is_held_to_it() -> TestResult {
    let now = chrono::Utc::now().timestamp();
    for scheme in TIMED {
        let (app, jobs) = endpoint(secrets());
        for age in [301 + 5, 3_600, 30 * 86_400] {
            let time = Some(now - age);
            let signature = sign(scheme, "secret-of-own", b"{}", time);
            let header = (
                "x-hub-signature-256",
                format!("sha256={}", digest(&signature)),
            );
            let plain = ("content-type", "text/plain".to_string());
            let signed = signed_payload(scheme, time, b"{}");
            let answer = answer(&app, &[plain, header], signed).await?;
            let why = INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE;
            assert_eq!(answer, refused(why), "{scheme:?}, {age} seconds");
        }
        assert_eq!(jobs.snapshot().len(), 0, "{scheme:?}");
    }
    Ok(())
}

/// Whatever header it comes in the second time.
#[tokio::test]
async fn a_signature_is_accepted_once() -> TestResult {
    let now = chrono::Utc::now().timestamp();
    for scheme in TIMED {
        let (app, jobs) = endpoint(secrets());
        let signature = sign(scheme, "secret-of-own", b"{}", Some(now));
        let digest = digest(&signature);
        let list = || format!("t={now},v1={digest}");
        let time = ("x-slack-request-timestamp", now.to_string());
        let ways = match scheme {
            SignatureScheme::Slack => vec![vec![("x-slack-signature", signature.clone()), time]],
            _ => vec![
                vec![("x-oneuptime-signature", list())],
                vec![("stripe-signature", list())],
            ],
        };
        let first = ways.first().ok_or("a way to send it")?;
        assert_eq!(answer(&app, first, "{}").await?, taken(), "{scheme:?}");
        let again = refused(INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE);
        for headers in &ways {
            assert_eq!(answer(&app, headers, "{}").await?, again, "{headers:?}");
        }
        let signed = signed_payload(scheme, Some(now), b"{}");
        let alone = [("x-hub-signature-256", format!("sha256={digest}"))];
        assert_eq!(answer(&app, &alone, signed).await?, again, "{scheme:?}");
        assert_eq!(jobs.snapshot().len(), 1, "{scheme:?}");
    }
    Ok(())
}

/// A sender whose secret is being replaced signs with both, as Stripe does.
#[tokio::test]
async fn each_signature_of_an_accepted_request_is_used_up() -> TestResult {
    let now = chrono::Utc::now().timestamp();
    let (app, jobs) = endpoint(secrets());
    let by = |secret: &str| {
        let signature = sign(SignatureScheme::Stripe, secret, b"{}", Some(now));
        format!("v1={}", digest(&signature))
    };
    let (old, new) = (by("secret-of-own"), by("secret-of-stripe"));
    let header = |signatures: String| [("stripe-signature", format!("t={now},{signatures}"))];
    let both = answer(&app, &header(format!("{old},{new}")), "{}").await?;
    assert_eq!(both, taken());
    for signatures in [old.clone(), new.clone(), format!("{new},{old}")] {
        let again = answer(&app, &header(signatures), "{}").await?;
        assert_eq!(again, refused(INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE));
    }
    assert_eq!(jobs.snapshot().len(), 1);
    Ok(())
}

/// As each of them signs it, in the shape of what it sends.
#[tokio::test]
async fn what_github_stripe_slack_and_others_sign_is_taken() -> TestResult {
    let now = chrono::Utc::now().timestamp();
    let (app, jobs) = endpoint(secrets());
    let hub = |body: &str| {
        let signature = sign(
            SignatureScheme::GitHub,
            "secret-of-github",
            body.as_bytes(),
            None,
        );
        vec![("x-hub-signature-256", signature)]
    };
    let bodies = [
        r#"{"zen":"Keep it logically awesome.","hook_id":1}"#,
        "payload=%7B%22ref%22%3A%22refs%2Fheads%2Fmain%22%7D",
        "",
        // A text of a script of one's own.
        "disk 97.5 % full",
        "12.5",
        "20.04.6 LTS",
        "v0.1: out",
        "v0:1:out",
    ];
    for body in bodies {
        assert_eq!(answer(&app, &hub(body), body).await?, taken(), "{body}");
    }
    // The time at which it is sent, as the text that is signed.
    let time = format!("{now}.25");
    assert_eq!(answer(&app, &hub(&time), time.clone()).await?, taken());

    let event = r#"{"id":"evt_1","object":"event"}"#;
    let stripe = sign(
        SignatureScheme::Stripe,
        "secret-of-stripe",
        event.as_bytes(),
        Some(now),
    );
    let of_tests = "0".repeat(64);
    let header = [("stripe-signature", format!("{stripe},v0={of_tests}"))];
    assert_eq!(answer(&app, &header, event).await?, taken());

    let command = "token=t&command=%2Fweather&text=94070";
    let slack = sign(
        SignatureScheme::Slack,
        "secret-of-slack",
        command.as_bytes(),
        Some(now),
    );
    let header = [
        ("x-slack-signature", slack),
        ("x-slack-request-timestamp", now.to_string()),
    ];
    assert_eq!(answer(&app, &header, command).await?, taken());
    assert_eq!(jobs.snapshot().len(), bodies.len() + 3);
    Ok(())
}

/// A sender that signs for several receivers, each in the way that one reads.
#[tokio::test]
async fn a_request_that_is_signed_in_several_ways_is_taken() -> TestResult {
    let now = chrono::Utc::now().timestamp();
    let (app, jobs) = endpoint(secrets());
    // The same in both, as they are signed alike.
    let same = sign(
        SignatureScheme::OneUptime,
        "secret-of-own",
        b"{}",
        Some(now),
    );
    let headers = [
        ("x-oneuptime-signature", same.clone()),
        ("stripe-signature", same),
    ];
    assert_eq!(answer(&app, &headers, "{}").await?, taken());

    // The same body comes again, signed for its own time: only GitHub's signature is the same.
    for time in [now - 2, now - 1] {
        let own = sign(
            SignatureScheme::OneUptime,
            "secret-of-own",
            b"{}",
            Some(time),
        );
        let github = sign(SignatureScheme::GitHub, "secret-of-github", b"{}", None);
        let headers = [
            ("x-oneuptime-signature", own),
            ("x-hub-signature-256", github),
        ];
        assert_eq!(answer(&app, &headers, "{}").await?, taken(), "{time}");
    }
    assert_eq!(jobs.snapshot().len(), 3);
    Ok(())
}

fn many_secrets(count: usize) -> Vec<String> {
    (0..count)
        .map(|number| format!("secret-{number}"))
        .collect()
}

/// The whole request is gone over with each secret, which takes too long for all of many.
#[tokio::test]
async fn a_large_request_is_tried_with_the_first_of_many_secrets() -> TestResult {
    let (app, jobs) = endpoint(many_secrets(40));
    let body = Bytes::from(vec![b'x'; 16 * 1024 * 1024]);
    let signed = |secret: &str| {
        let signature = sign(SignatureScheme::GitHub, secret, &body, None);
        [("x-hub-signature-256", signature)]
    };
    let first = answer(&app, &signed("secret-20"), body.clone()).await?;
    assert_eq!(first, taken());
    let last = answer(&app, &signed("secret-39"), body.clone()).await?;
    let why = INCOMING_REQUEST_SIGNATURE_NOT_CHECKED_MESSAGE;
    assert_eq!(last, refused(why));
    // As it says, the secret itself is taken.
    let secret = [("x-oneuptime-secret", "secret-39".to_string())];
    assert_eq!(answer(&app, &secret, body).await?, taken());
    assert_eq!(jobs.snapshot().len(), 2);
    Ok(())
}

/// A health check, and a page that somebody opens, share a thread with the requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_a_signature_is_tried_with_many_secrets() -> TestResult {
    let goes_on = tokio::spawn(async move {
        let others = OtherWork::begin();
        // A longer body is read beside the others, and what follows would be done there as well.
        let (app, _jobs) = endpoint(many_secrets(5_000));
        let body = Bytes::from(vec![b'x'; 60_000]);
        let header = [("x-hub-signature-256", format!("sha256={}", "0".repeat(64)))];
        // What is done besides is done once without a signature to try, as long as it takes.
        let _ = answer(&app, &[], body.clone()).await?;
        tokio::task::yield_now().await;
        others.longest_wait();
        let wrong = answer(&app, &header, body).await?;
        tokio::task::yield_now().await;
        let why = INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE;
        assert_eq!(wrong, refused(why));
        Ok::<_, Box<dyn Error + Send + Sync>>(others.longest_wait())
    });
    let waited = goes_on.await??;
    assert!(waited.as_millis() < 100, "{waited:?}");
    Ok(())
}
