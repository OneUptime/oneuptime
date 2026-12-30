//! A post to a webhook somebody gave: the one of a status page subscriber, about an event
//! (`executors::status_page_subscribers`) or about the subscription itself
//! (`ou-domain-platform`, `status_page_subscribers`), and the one a form's submissions go to.

use crate::user_notifications::resolve_url_ips;
use chrono::Utc;
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::client::{backoff_delay, parse_retry_after, unanswered_reason};
use ou_http_kit::ssrf::{pinned_client, SsrfPolicy};
use ou_http_kit::trusting_process_roots;
use ou_notifications::another_try::{AnotherTry, NotSent};
use ou_notifications::smtp_egress::SystemResolver;
use ou_notifications::webhook_target::allowed_webhook_target;
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::redirect;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

/// How long an endpoint that is away for the moment is waited for.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// How often it is asked again.
    pub retries: u32,
    /// How long it may take to answer, each time.
    pub answer_timeout: Duration,
    /// No retry begins later than this after the first attempt.
    pub gives_up_after: Duration,
}

/// A restart, or a deployment, is over by the last time.
const WITH_A_SUBSCRIBER: Patience = Patience {
    retries: 3,
    answer_timeout: Duration::from_secs(30),
    gives_up_after: Duration::from_secs(2 * 60),
};
/// The least that is waited before the first retry, twice as much before each next one.
const FIRST_PAUSE: Duration = Duration::from_secs(1);

/// Why one attempt delivered nothing.
struct Refusal {
    problem: String,
    /// The same post may be taken in a moment.
    is_for_now: bool,
    /// How long the endpoint asks to wait.
    asked_pause: Option<Duration>,
}

impl Refusal {
    fn for_good(problem: impl ToString) -> Self {
        Self {
            problem: problem.to_string(),
            is_for_now: false,
            asked_pause: None,
        }
    }

    fn for_now(problem: impl ToString) -> Self {
        Self {
            is_for_now: true,
            ..Self::for_good(problem)
        }
    }
}

/// Posts `body` to a subscriber's endpoint, as [`post_to_webhook`] does, counting the delivery
/// once across retries for OneUptime Health > Delivery and `notification.send.count`.
///
/// # Errors
///
/// Why it was not delivered, without the address, which may hold a secret.
pub async fn post_to_subscriber_webhook(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
) -> Result<(), String> {
    post_subscriber_webhook(policy, url, body)
        .await
        .map_err(|refusal| refusal.problem)
}

/// [`post_to_subscriber_webhook`] for what a job posts, which can wait longer.
///
/// # Errors
///
/// Why it was not delivered, without the address, and whether another try may help.
pub async fn try_subscriber_webhook(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
) -> Result<(), NotSent> {
    let posted = post_subscriber_webhook(policy, url, body).await;
    posted.map_err(|refusal| NotSent {
        why: refusal.problem,
        another_try: AnotherTry::soon_if(refusal.is_for_now),
    })
}

async fn post_subscriber_webhook(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
) -> Result<(), Refusal> {
    let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Webhook)
        .via(DeliveryProvider::Webhook)
        .to_destination(DeliveryDestination::StatusPageSubscriber)
        .on_settings(DeliveryConfig::Project);
    let posted = post(policy, url, body, &WITH_A_SUBSCRIBER, false).await;
    dispatch.end_as_sent(posted.is_ok());
    posted
}

/// Posts `body` to the endpoint at `url`, which `policy` must let OneUptime call: at the
/// addresses that were checked, and following no redirect. An endpoint that does not answer, or
/// that answers that it cannot take it now, is asked again, as `patience` says.
///
/// Refusals of private-network addresses name the installation settings
/// (`ALLOW_PRIVATE_NETWORK_WEBHOOKS` and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`) so operators know
/// how to allow a team-configured webhook target.
///
/// # Errors
///
/// Why it was not delivered, without the address, which may hold a secret.
pub async fn post_to_webhook(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
    patience: &Patience,
) -> Result<(), String> {
    let posted = post(policy, url, body, patience, true).await;
    posted.map_err(|refusal| refusal.problem)
}

async fn post(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
    patience: &Patience,
    use_webhook_target: bool,
) -> Result<(), Refusal> {
    let begun = Instant::now();
    let mut retries = 0;
    loop {
        let Err(refusal) = post_once(policy, url, body, patience, use_webhook_target).await else {
            return Ok(());
        };
        // Up to twice as long, at random: what an endpoint missed together is not all sent to it
        // again together.
        let pause = refusal.asked_pause.unwrap_or_else(|| {
            let least = backoff_delay(FIRST_PAUSE, patience.gives_up_after, retries);
            least + least.mul_f64(rand::random())
        });
        let is_over =
            retries == patience.retries || begun.elapsed() + pause >= patience.gives_up_after;
        if is_over || !refusal.is_for_now {
            return Err(refusal);
        }
        tokio::time::sleep(pause).outside().await;
        retries += 1;
    }
}

async fn post_once(
    policy: &SsrfPolicy,
    url: &str,
    body: &Value,
    patience: &Patience,
    use_webhook_target: bool,
) -> Result<(), Refusal> {
    let (endpoint, addresses) = if use_webhook_target {
        allowed_webhook_target(policy, &SystemResolver, "Webhook URL", url)
            .outside()
            .await
            .map_err(|refused| {
                if refused.may_pass {
                    Refusal::for_now(refused.words)
                } else {
                    Refusal::for_good(refused.words)
                }
            })?
    } else {
        // A name the policy refuses is not even looked up.
        policy.validate_url(url).map_err(Refusal::for_good)?;
        let addresses = resolve_url_ips(url).outside().await;
        let addresses = addresses.map_err(Refusal::for_now)?;
        let endpoint = policy
            .validate_url_and_ips(url, &addresses)
            .map_err(Refusal::for_good)?;
        (endpoint, addresses)
    };
    let client = trusting_process_roots(reqwest::Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(patience.answer_timeout)
        .user_agent("OneUptime-Webhook/1.0");
    let client = pinned_client(client, &endpoint, addresses).build();
    let answer = client
        .map_err(Refusal::for_good)?
        .post(endpoint)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .json(body)
        .send()
        .outside()
        .await
        .map_err(|error| Refusal::for_now(unanswered_reason(&error, &[])))?;
    let status = answer.status();
    if status.is_success() {
        return Ok(());
    }
    let asked = answer.headers().get(RETRY_AFTER);
    let asked = asked.and_then(|value| value.to_str().ok());
    let longest = patience.gives_up_after;
    let asked = asked.and_then(|value| parse_retry_after(value, Utc::now(), longest));
    Err(Refusal {
        problem: format!("the endpoint answered {status}"),
        is_for_now: matches!(status.as_u16(), 408 | 425 | 429 | 500..=599),
        asked_pause: asked.map(|pause| pause.max(FIRST_PAUSE)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{answered, Endpoint};
    use axum::http::HeaderValue;
    use futures::future::join_all;
    use ou_http_kit::ssrf::AllowlistEntry;
    use serde_json::json;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    fn allowing_this_machine() -> SsrfPolicy {
        SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_owned())],
            ..SsrfPolicy::default()
        }
    }

    /// #17076: an endpoint that restarts misses nothing.
    #[tokio::test]
    async fn an_endpoint_that_is_away_for_five_seconds_takes_the_post() -> TestResult {
        let endpoint = Endpoint::away_for(Duration::from_secs(5)).await?;
        let body = json!({ "eventType": "IncidentCreated", "data": { "title": "Störung" } });
        let url = format!("{}/hook", endpoint.url);
        post_to_subscriber_webhook(&allowing_this_machine(), &url, &body).await?;
        assert_eq!(endpoint.taken("/hook"), [body]);
        for asked in endpoint.asked() {
            assert_eq!(
                asked.headers["content-type"],
                "application/json; charset=utf-8"
            );
            assert_eq!(asked.headers["user-agent"], "OneUptime-Webhook/1.0");
        }
        Ok(())
    }

    /// What an endpoint missed together does not come again together: each post waits for a time
    /// of its own.
    #[tokio::test]
    async fn the_posts_an_endpoint_missed_come_again_spread_out() -> TestResult {
        let endpoint =
            Endpoint::answering(|_, before| answered(if before == 0 { 503 } else { 200 })).await?;
        let policy = allowing_this_machine();
        let (policy, body) = (&policy, &json!({}));
        let urls: Vec<String> = (0..20)
            .map(|number| format!("{}/{number}", endpoint.url))
            .collect();
        let posted = urls
            .iter()
            .map(|url| post_to_subscriber_webhook(policy, url, body));
        for posted in join_all(posted).await {
            posted?;
        }
        let asked = endpoint.asked();
        let mut pauses: Vec<Duration> = Vec::new();
        for number in 0..20 {
            let mut of_one = asked
                .iter()
                .filter(|asked| asked.path == format!("/{number}"));
            let first = of_one.next().ok_or("not posted")?.at;
            let second = of_one.next().ok_or("not posted again")?.at;
            pauses.push(second - first);
        }
        pauses.sort();
        let (shortest, longest) = (pauses[0], pauses[19]);
        assert!(shortest >= Duration::from_secs(1), "{pauses:?}");
        assert!(
            longest - shortest > Duration::from_millis(300),
            "{pauses:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_endpoint_that_asks_for_a_pause_is_left_alone_for_so_long() -> TestResult {
        let endpoint = Endpoint::answering(|path, before| {
            let mut response = answered(if before == 0 { 429 } else { 200 });
            let pause = if path == "/soon" { "2" } else { "86400" };
            let headers = response.headers_mut();
            headers.insert("retry-after", HeaderValue::from_static(pause));
            response
        })
        .await?;
        let policy = allowing_this_machine();
        let url = format!("{}/soon", endpoint.url);
        post_to_subscriber_webhook(&policy, &url, &json!({})).await?;
        let asked = endpoint.asked();
        let [first, second] = asked.as_slice() else {
            return Err(format!("{asked:?}").into());
        };
        let pause = second.at - first.at;
        assert!(pause >= Duration::from_secs(2), "{pause:?}");

        // Nobody waits for a day.
        let url = format!("{}/tomorrow", endpoint.url);
        let posted = post_to_subscriber_webhook(&policy, &url, &json!({})).await;
        assert!(posted.is_err());
        assert_eq!(endpoint.asked().len(), 3);
        Ok(())
    }

    /// What will not change is not asked again: an endpoint that refuses the message, one that
    /// sends it elsewhere, and an address OneUptime does not call at all.
    #[tokio::test]
    async fn a_refusal_for_good_is_asked_once_and_names_no_address() -> TestResult {
        let endpoint = Endpoint::answering(|path, _| {
            let status = path.trim_start_matches("/s3cret-").parse();
            let mut response = answered(status.unwrap_or(500));
            let elsewhere = HeaderValue::from_static("http://127.0.0.1:9/elsewhere");
            response.headers_mut().insert("location", elsewhere);
            response
        })
        .await?;
        for (policy, status, asked) in [
            (allowing_this_machine(), 400, 1),
            (allowing_this_machine(), 404, 1),
            (allowing_this_machine(), 302, 1),
            (SsrfPolicy::default(), 200, 0),
        ] {
            let before = endpoint.asked().len();
            let url = format!("{}/s3cret-{status}", endpoint.url);
            let posted = try_subscriber_webhook(&policy, &url, &json!({})).await;
            let not_sent = posted.err().ok_or(format!("{status} was taken"))?;
            assert!(!not_sent.why.contains("s3cret"), "{not_sent:?}");
            assert!(!not_sent.another_try.is_due(), "{not_sent:?}");
            assert_eq!(endpoint.asked().len() - before, asked, "{status}");
        }
        Ok(())
    }

    /// One that never comes back is given up after three retries, and the error, which is
    /// logged, does not hold its address.
    #[tokio::test]
    async fn an_endpoint_that_stays_away_is_given_up() -> TestResult {
        let endpoint = Endpoint::answering(|_, _| answered(503)).await?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let policy = allowing_this_machine();
        let post = |url: String| {
            let policy = &policy;
            async move { try_subscriber_webhook(policy, &url, &json!({})).await }
        };
        let (answers, silent) = tokio::join!(
            post(format!("{}/s3cret", endpoint.url)),
            post(format!("http://{closed}/s3cret")),
        );
        for posted in [answers, silent] {
            let not_sent = posted.err().ok_or("it was taken")?;
            assert!(!not_sent.why.contains("s3cret"), "{not_sent:?}");
            assert!(not_sent.another_try.is_due(), "{not_sent:?}");
        }
        assert_eq!(endpoint.asked().len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn post_to_webhook_private_refusal_names_the_webhook_settings() -> TestResult {
        let patience = Patience {
            retries: 1,
            answer_timeout: Duration::from_secs(5),
            gives_up_after: Duration::from_secs(10),
        };
        let err = post_to_webhook(
            &SsrfPolicy::default(),
            "http://10.1.2.3:8080/form?token=s3cr3t",
            &json!({ "ok": true }),
            &patience,
        )
        .await
        .err()
        .ok_or("private address should be refused")?;
        assert!(
            err.contains("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                && err.contains("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"),
            "refusal should name webhook settings: {err}"
        );
        assert!(!err.contains("s3cr3t"), "refusal must not leak url: {err}");
        Ok(())
    }
}
