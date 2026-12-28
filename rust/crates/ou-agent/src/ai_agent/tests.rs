//! The loop all AI agents share, against a OneUptime of the test's own: one in memory under a
//! paused clock, where a day passes at once, and one over HTTP.

use super::in_memory::{answered, secs, usual, usual_pace, words, InMemory};
use super::ingest::{classify_ingest_response, Ingest, IngestClient, IngestResponse};
use super::jobs::{JobReport, ReadyCommand, StopRequest};
use super::session::AgentIdentity;
use super::{AgentPace, AiAgent, AiAgentKind};
use crate::framework::build_http_client;
use crate::health::HealthState;
use crate::test_support::{joined, LogCapture};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, Instant};

mod jobs;
mod stopping;

type TestResult = Result<(), Box<dyn Error>>;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// An agent whose commands take as long as the test says and end as it says.
struct TestAgent {
    job_takes: Duration,
    /// What comes of a command; the reason when the agent refuses it.
    outcome: Result<JobReport, String>,
    /// OneUptime's reason to stop, as each command saw it when it ended.
    stopped_for: Arc<Mutex<Vec<Option<String>>>>,
    identities: Mutex<Vec<Option<String>>>,
    /// How often it finds that it must not register before it may.
    looks_held_back: Mutex<u32>,
}

#[async_trait]
impl AiAgentKind for TestAgent {
    async fn held_back(&self) -> Option<String> {
        let mut left = self.looks_held_back.lock();
        *left = left.checked_sub(1)?;
        Some("This node is a swarm worker.".to_string())
    }

    fn registration(&self) -> Value {
        json!({ "resourceIdentifier": "docker-1" })
    }

    fn heartbeat(&self) -> Value {
        json!({ "agentVersion": "18.8.0" })
    }

    fn describe_refusal(&self, refusal: &IngestResponse) -> String {
        format!("OneUptime refused the registration: {}", refusal.said())
    }

    fn identity_changed(&self, identity: Option<&AgentIdentity>) {
        let key = identity.map(|identity| identity.agent_key.clone());
        self.identities.lock().push(key);
    }

    fn prepare(
        &self,
        _identity: &AgentIdentity,
        _job: &Value,
    ) -> Result<Box<dyn ReadyCommand>, String> {
        let report = self.outcome.clone()?;
        Ok(Box::new(TestCommand {
            takes: self.job_takes,
            report,
            stopped_for: Arc::clone(&self.stopped_for),
        }))
    }
}

struct TestCommand {
    takes: Duration,
    report: JobReport,
    stopped_for: Arc<Mutex<Vec<Option<String>>>>,
}

#[async_trait]
impl ReadyCommand for TestCommand {
    fn shown(&self) -> String {
        "docker ps".to_string()
    }

    fn tier(&self) -> &str {
        "Read"
    }

    async fn run(&self, stop: StopRequest) -> JobReport {
        sleep(self.takes).await;
        self.stopped_for.lock().push(stop.reason());
        self.report.clone()
    }
}

/// What a command that printed one line comes to.
fn it_ran() -> JobReport {
    JobReport {
        success: true,
        output: "[stdout]\nweb-1\n".to_string(),
        exit_code: Some(0),
        error_message: None,
    }
}

/// An agent at work, until it is told to stop.
struct Running {
    kind: Arc<TestAgent>,
    health: Arc<HealthState>,
    stop: watch::Sender<bool>,
    ends: tokio::task::JoinHandle<Result<(), crate::framework::AgentError>>,
}

fn start(one_uptime: Arc<dyn Ingest>, pace: AgentPace, job_takes: Duration) -> Running {
    start_with(one_uptime, pace, job_takes, Ok(it_ran()))
}

fn start_with(
    one_uptime: Arc<dyn Ingest>,
    pace: AgentPace,
    job_takes: Duration,
    outcome: Result<JobReport, String>,
) -> Running {
    let kind = Arc::new(TestAgent {
        job_takes,
        outcome,
        stopped_for: Arc::default(),
        identities: Mutex::new(Vec::new()),
        looks_held_back: Mutex::new(0),
    });
    let health = Arc::new(HealthState::new("test"));
    let (stop, stopped) = watch::channel(false);
    let agent = AiAgent::new(
        Arc::clone(&kind) as Arc<dyn AiAgentKind>,
        one_uptime,
        words(),
        pace,
        Arc::clone(&health),
    );
    Running {
        kind,
        health,
        stop,
        ends: tokio::spawn(agent.run(stopped)),
    }
}

impl Running {
    async fn stop(self) -> TestResult {
        self.stop.send(true)?;
        Ok(self.ends.await??)
    }
}

/// Runs an agent with its default pace against `one_uptime` for `time`, and stops it.
async fn run_for(one_uptime: &Arc<InMemory>, job_takes: Duration, time: Duration) -> TestResult {
    let agent = start(
        Arc::clone(one_uptime) as Arc<dyn Ingest>,
        usual_pace(),
        job_takes,
    );
    sleep(time).await;
    agent.stop().await
}

/// The times between one and the next.
fn gaps(times: &[Duration]) -> Vec<Duration> {
    times.windows(2).map(|two| two[1] - two[0]).collect()
}

/// Whether `time` is `expected`, but for the clock's own steps.
fn is_about(time: Duration, expected: Duration) -> bool {
    time.abs_diff(expected) < Duration::from_millis(50)
}

fn count(text: &str, level: &str, words: &str) -> usize {
    let lines = text.lines();
    lines
        .filter(|line| line.contains(level) && line.contains(words))
        .count()
}

/// What `/status` says of an agent: whether it is registered, when OneUptime last took it, and
/// what went wrong last.
#[tokio::test(start_paused = true)]
async fn the_status_says_how_oneuptime_takes_the_agent() -> TestResult {
    // After two minutes OneUptime no longer knows the agent, and does not take it back.
    let registrations = Mutex::new(0);
    let one_uptime = InMemory::with_job(json!({ "jobId": "job-1" }), move |seen| {
        let refused = |why: &str| (Duration::ZERO, answered(401, &json!({ "message": why })));
        if seen.path != "/register" {
            return if seen.at < 2 * MINUTE {
                usual(seen)
            } else {
                refused("This agent was reset.")
            };
        }
        let mut registrations = registrations.lock();
        *registrations += 1;
        if *registrations > 1 {
            return refused("This key was revoked.");
        }
        let identity = json!({
            "agentId": "agent-1",
            "agentKey": "key-1",
            "resourceId": "resource-1",
            "resourceName": "Docker 1",
        });
        (Duration::ZERO, answered(200, &identity))
    });
    let agent = start(one_uptime, usual_pace(), Duration::ZERO);
    let status = || {
        let now = agent.health.snapshot();
        (now.phase, now.ai_agent.unwrap_or_default())
    };
    sleep(secs(100)).await;
    let (phase, connected) = status();
    assert_eq!(phase, "connected");
    assert!(connected.registered);
    assert_eq!(connected.resource_id.as_deref(), Some("resource-1"));
    assert_eq!(connected.resource_name.as_deref(), Some("Docker 1"));
    assert_eq!(connected.agent_version.as_deref(), Some("18.8.0"));
    assert!(connected.last_registered_at.is_some());
    assert!(connected.last_heartbeat_at.is_some());
    assert!(connected.last_job_at.is_some());
    assert_eq!(
        (connected.last_error, connected.last_error_at),
        (None, None)
    );

    sleep(5 * MINUTE).await;
    let (phase, refused) = status();
    assert_eq!(phase, "registering");
    assert!(!refused.registered);
    assert_eq!(refused.last_heartbeat_at, connected.last_heartbeat_at);
    let last_error = refused.last_error.unwrap_or_default();
    assert!(last_error.contains("This key was revoked."), "{last_error}");
    assert!(refused.last_error_at.is_some());
    agent.stop().await
}

/// OneUptime holds the requests of an idle agent for a day, then restarts and turns each away
/// at once for ten minutes.
#[tokio::test(start_paused = true)]
async fn an_agent_that_was_idle_for_a_day_owes_no_requests() -> TestResult {
    const DAY: Duration = Duration::from_secs(86_400);
    let logs = LogCapture::start()?;
    let is_away = |at: Duration| at >= DAY && at < DAY + 10 * MINUTE;
    let one_uptime = InMemory::new(move |seen| {
        if is_away(seen.at) {
            return (Duration::ZERO, answered(503, &json!({})));
        }
        usual(seen)
    });
    run_for(&one_uptime, Duration::ZERO, DAY + HOUR + secs(10)).await?;

    let claims = one_uptime.times("/claim-next-job");
    for gap in gaps(&claims) {
        assert!(gap >= secs(3), "two requests for work {gap:?} apart");
    }
    let while_away = claims.iter().filter(|at| is_away(**at)).count();
    // After about 6, 12, 24 and 48 seconds, then every minute or so.
    assert!((9..=16).contains(&while_away), "{while_away} requests");
    let beats = one_uptime.times("/heartbeat");
    assert_eq!(beats.len(), 25 * 60 * 2);
    for gap in gaps(&beats) {
        assert!(is_about(gap, secs(30)), "heartbeats {gap:?} apart");
    }
    // The log says once that OneUptime does not answer, and once that it does again.
    let text = logs.text()?;
    for (level, words) in [
        (
            "WARN",
            "Could not ask OneUptime for work: OneUptime answered HTTP 503",
        ),
        (
            "INFO",
            "OneUptime answers the agent's requests for work again.",
        ),
        ("WARN", "Heartbeat failed: OneUptime answered HTTP 503"),
        ("INFO", "Heartbeats are reaching OneUptime again."),
    ] {
        assert_eq!(count(&text, level, words), 1, "{words}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn heartbeats_keep_their_pace_while_a_command_runs() -> TestResult {
    let one_uptime = InMemory::new(|seen| {
        let is_first_claim = seen.path == "/claim-next-job" && seen.at < secs(1);
        if is_first_claim {
            return (
                secs(1),
                answered(200, &json!({ "job": { "jobId": "job-1" } })),
            );
        }
        usual(seen)
    });
    run_for(&one_uptime, 10 * MINUTE, 12 * MINUTE + secs(10)).await?;
    let beats = one_uptime.times("/heartbeat");
    assert_eq!(beats.len(), 24);
    assert!(gaps(&beats).into_iter().all(|gap| is_about(gap, secs(30))));
    // One job at a time: the next request goes out as soon as the command has ended.
    let claims = one_uptime.times("/claim-next-job");
    assert!(is_about(claims[1], secs(1) + 10 * MINUTE), "{claims:?}");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_agent_asks_again_when_oneuptime_says() -> TestResult {
    let one_uptime = InMemory::new(|seen| {
        let minutes = seen.at.as_secs() / 60;
        match (seen.path.as_str(), minutes) {
            ("/claim-next-job", 0) => {
                let answer = answered(429, &json!({ "retryAfterSeconds": 120 }));
                (Duration::ZERO, answer)
            }
            // Later than any agent waits.
            ("/claim-next-job", 2) => {
                let answer =
                    classify_ingest_response(503, None, "Down for today", Some("86400"), None);
                (Duration::ZERO, answer)
            }
            ("/claim-next-job", _) => {
                let body = json!({ "job": null, "pollAfterSeconds": 12 });
                (Duration::ZERO, answered(200, &body))
            }
            _ => usual(seen),
        }
    });
    run_for(&one_uptime, Duration::ZERO, 8 * MINUTE).await?;
    let waits = gaps(&one_uptime.times("/claim-next-job"));
    assert!((secs(120)..=secs(126)).contains(&waits[0]), "{waits:?}");
    assert!((secs(300)..=secs(306)).contains(&waits[1]), "{waits:?}");
    assert!(is_about(waits[2], secs(12)), "{waits:?}");
    Ok(())
}

/// A proxy on the way ends every request it held for ten seconds.
#[tokio::test(start_paused = true)]
async fn requests_that_are_cut_on_the_way_are_held_for_less() -> TestResult {
    let logs = LogCapture::start()?;
    let one_uptime = InMemory::new(|seen| {
        let is_held = seen.body["waitSeconds"].as_u64().unwrap_or(0) > 10;
        if seen.path == "/claim-next-job" && is_held {
            let cut = "Could not reach OneUptime: connection closed";
            return (secs(10), IngestResponse::unanswered(cut.to_string()));
        }
        usual(seen)
    });
    run_for(&one_uptime, Duration::ZERO, HOUR + 2 * MINUTE).await?;
    let asked = one_uptime.to("/claim-next-job");
    let waits: Vec<u64> = asked
        .iter()
        .map(|seen| seen.body["waitSeconds"].as_u64().unwrap_or(0))
        .collect();
    assert_eq!(waits[..4], [25, 12, 6, 6]);
    let full_again = asked
        .iter()
        .skip(1)
        .find(|seen| seen.body["waitSeconds"] == 25);
    let full_again = full_again.ok_or("the full wait is never tried again")?;
    let last_cut = asked[1].at + secs(10);
    assert!(full_again.at >= last_cut + HOUR, "{full_again:?}");
    assert!(
        full_again.at <= last_cut + HOUR + secs(12),
        "{full_again:?}"
    );
    let text = logs.text()?;
    assert!(text.contains("failed after 10s: a proxy or load balancer between this agent and OneUptime may close requests sooner. For the next hour they wait at most 12s (25s before); set ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS to choose."), "{text}");
    Ok(())
}

/// When the agent tried to register, for `minutes`, against a OneUptime that answers each try
/// with what `answer` makes of it.
async fn tries_to_register(
    minutes: u32,
    answer: impl Fn(usize) -> IngestResponse + Send + Sync + 'static,
) -> Result<Vec<Duration>, Box<dyn Error>> {
    let tries = Mutex::new(0);
    let one_uptime = InMemory::new(move |seen| {
        if seen.path != "/register" {
            return usual(seen);
        }
        let mut tries = tries.lock();
        *tries += 1;
        (Duration::ZERO, answer(*tries))
    });
    run_for(&one_uptime, Duration::ZERO, minutes * MINUTE).await?;
    assert!(one_uptime.to("/claim-next-job").is_empty());
    assert!(one_uptime.to("/heartbeat").is_empty());
    Ok(gaps(&one_uptime.times("/register")))
}

#[tokio::test(start_paused = true)]
async fn a_registration_oneuptime_does_not_answer_is_tried_again_every_minute() -> TestResult {
    let waits = tries_to_register(5, |tries| match tries {
        3 => classify_ingest_response(429, None, "", Some("100"), None),
        _ => IngestResponse::unanswered("Could not reach OneUptime".to_string()),
    });
    let expected = [30, 60, 100, 60].map(secs);
    let waits = waits.await?;
    let is_kept = |(wait, expected): (&Duration, &Duration)| is_about(*wait, *expected);
    assert!(waits.iter().zip(&expected).all(is_kept), "{waits:?}");
    assert_eq!(waits.len(), expected.len());
    Ok(())
}

/// Wrong settings, a server that is too old, or one that gives no key: nothing the agent can
/// change by asking again.
#[tokio::test(start_paused = true)]
async fn a_refusal_that_only_a_person_can_end_is_said_once_and_asked_again_every_five_minutes(
) -> TestResult {
    let answers = [
        (
            403,
            json!({ "message": "This key is not known." }),
            "OneUptime refused the registration: This key is not known.",
        ),
        (
            400,
            json!({ "message": "No such type.", "reason": "resource_type_invalid" }),
            "OneUptime refused the registration: No such type.",
        ),
        (
            404,
            json!({ "message": "No such host.", "reason": "resource_not_found" }),
            "OneUptime refused the registration: No such host.",
        ),
        (404, json!({}), "Upgrade OneUptime."),
        (200, json!({ "agentId": "agent-1" }), "No id and key."),
    ];
    for (status, body, said) in answers {
        let logs = LogCapture::start()?;
        let waits = tries_to_register(16, move |_| answered(status, &body)).await?;
        assert_eq!(waits.len(), 3, "{said}: {waits:?}");
        assert!(
            waits.iter().all(|wait| is_about(*wait, secs(300))),
            "{waits:?}"
        );
        assert_eq!(count(&logs.text()?, "ERROR", said), 1, "{said}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn two_agents_with_one_identity_are_said_after_ten_minutes() -> TestResult {
    let logs = LogCapture::start()?;
    let online = |hint: Value| {
        let body = json!({
            "message": "It is online.",
            "reason": "previous_instance_online",
            "retryAfterSeconds": hint,
        });
        answered(403, &body)
    };
    let waits = tries_to_register(21, move |tries| match tries {
        1 => online(Value::Null),
        2 => online(json!(35)),
        // No longer than a minute, and one try without an answer does not begin it anew.
        3 => online(json!(3600)),
        4 => IngestResponse::unanswered("Could not reach OneUptime".to_string()),
        _ => online(json!(60)),
    })
    .await?;
    let first: Vec<u64> = waits[..5].iter().map(Duration::as_secs).collect();
    assert_eq!(first, [20, 35, 60, 30, 60]);
    // It asks every minute for ten minutes, then every five.
    let ten_minutes: Duration = waits.iter().take_while(|wait| **wait < 2 * MINUTE).sum();
    assert!(
        (10 * MINUTE..12 * MINUTE).contains(&ten_minutes),
        "{waits:?}"
    );
    assert!(is_about(*waits.last().ok_or("none")?, 5 * MINUTE));
    let text = logs.text()?;
    assert_eq!(
        count(&text, "INFO", "Waiting for the agent before: It is online."),
        1
    );
    assert_eq!(count(&text, "ERROR", "Two agents have one identity."), 1);
    Ok(())
}

/// An agent that must not register from where it runs sends nothing, says why once and looks
/// again every minute.
#[tokio::test(start_paused = true)]
async fn an_agent_that_is_held_back_registers_as_soon_as_it_may() -> TestResult {
    let logs = LogCapture::start()?;
    let one_uptime = InMemory::new(usual);
    let agent = start(
        Arc::clone(&one_uptime) as Arc<dyn Ingest>,
        usual_pace(),
        Duration::ZERO,
    );
    *agent.kind.looks_held_back.lock() = 3;
    sleep(secs(170)).await;
    assert!(one_uptime.seen().is_empty(), "{:?}", one_uptime.seen());
    let last_error = || {
        agent
            .health
            .snapshot()
            .ai_agent
            .and_then(|now| now.last_error)
    };
    assert_eq!(
        last_error().as_deref(),
        Some("This node is a swarm worker.")
    );
    assert!(!agent.health.is_ready());

    sleep(secs(20)).await;
    let registered = one_uptime.times("/register");
    assert_eq!(registered.len(), 1);
    assert!(is_about(registered[0], 3 * MINUTE), "{registered:?}");
    assert!(agent.health.is_ready());
    assert_eq!(last_error(), None);
    agent.stop().await?;
    let text = logs.text()?;
    assert_eq!(count(&text, "INFO", "This node is a swarm worker."), 1);
    assert_eq!(count(&text, "ERROR", ""), 0, "{text}");

    // Held back for good, it stops as soon as it is told to, with nothing to sign off.
    let nobody = InMemory::new(usual);
    let agent = start(
        Arc::clone(&nobody) as Arc<dyn Ingest>,
        usual_pace(),
        Duration::ZERO,
    );
    *agent.kind.looks_held_back.lock() = u32::MAX;
    sleep(secs(90)).await;
    let told = Instant::now();
    agent.stop().await?;
    assert!(told.elapsed() < secs(1));
    assert!(nobody.seen().is_empty());
    Ok(())
}

/// An agent that waits for work, and one that is being registered, when they are told to stop.
#[tokio::test(start_paused = true)]
async fn an_agent_that_stops_ends_its_wait_and_signs_off_last() -> TestResult {
    let one_uptime = InMemory::new(usual);
    let agent = start(
        Arc::clone(&one_uptime) as Arc<dyn Ingest>,
        usual_pace(),
        Duration::ZERO,
    );
    sleep(secs(40)).await;
    let told = Instant::now();
    agent.stop().await?;
    assert!(told.elapsed() < secs(1), "{:?}", told.elapsed());
    let last = one_uptime.seen().pop().ok_or("nothing sent")?;
    assert_eq!(last.path, "/disconnect");
    assert_eq!(
        last.body,
        json!({ "agentId": "agent-1", "agentKey": "key-1" })
    );

    let slow = InMemory::new(|seen| match seen.path.as_str() {
        "/register" => (secs(3), usual(seen).1),
        _ => usual(seen),
    });
    let agent = start(
        Arc::clone(&slow) as Arc<dyn Ingest>,
        usual_pace(),
        Duration::ZERO,
    );
    sleep(secs(1)).await;
    agent.stop().await?;
    // OneUptime took the registration, so it is told that the agent is gone again.
    let paths: Vec<String> = slow.seen().into_iter().map(|seen| seen.path).collect();
    assert_eq!(paths, ["/register", "/disconnect"]);
    Ok(())
}

/// What an agent that OneUptime reset meets: over HTTP, with the intervals of a test.
#[derive(Default)]
struct OverHttp {
    seen: Mutex<Vec<(String, Value, Option<String>)>>,
    /// The key the agent has to show; a registration gives a new one.
    key: Mutex<u32>,
}

async fn serve_api(
    State(state): State<Arc<OverHttp>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    let token = headers.get("x-oneuptime-token");
    let token = token
        .and_then(|token| token.to_str().ok())
        .map(str::to_string);
    let path = uri.path().trim_start_matches("/ai").to_string();
    state.seen.lock().push((path.clone(), body.clone(), token));
    let mut key = state.key.lock();
    let ok = |body: Value| (StatusCode::OK, Json(body)).into_response();
    if path == "/register" {
        *key += 1;
        return ok(json!({ "agentId": "agent-1", "agentKey": format!("key-{key}") }));
    }
    if body["agentKey"] != format!("key-{key}") {
        let refused = json!({ "message": "The agent was reset." });
        return (StatusCode::UNAUTHORIZED, Json(refused)).into_response();
    }
    ok(json!({ "job": null, "status": "ok" }))
}

#[tokio::test]
async fn an_agent_that_was_reset_registers_again_and_goes_on_with_its_new_key() -> TestResult {
    let logs = LogCapture::start()?;
    let state = Arc::new(OverHttp::default());
    let app = Router::new()
        .fallback(serve_api)
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let http = build_http_client(None, secs(5), false)?;
    let agent_name = "oneuptime-resource-ai-agent/18.8.0".to_string();
    let client = IngestClient::new(
        &base,
        "/ai",
        "settings-key",
        agent_name,
        "ONEUPTIME_URL",
        http,
    );
    let pace = AgentPace {
        claim_every: Duration::from_millis(20),
        claim_wait_seconds: 0,
        heartbeat_every: Duration::from_millis(20),
        ..usual_pace()
    };
    let agent = start(Arc::new(client), pace, Duration::ZERO);
    let accepted_with = |key: &str| {
        let seen = state.seen.lock();
        let beats = seen.iter().filter(|(path, ..)| path == "/heartbeat");
        beats.filter(|(_, body, _)| body["agentKey"] == key).count()
    };
    let until = |key: &'static str| async move {
        while accepted_with(key) < 3 {
            sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(secs(10), until("key-1")).await?;
    // Somebody resets the agent: its key is no longer taken.
    *state.key.lock() += 1;
    let reset_at = state.seen.lock().len();
    tokio::time::timeout(secs(10), until("key-3")).await?;
    assert_eq!(agent.health.snapshot().agent_id.as_deref(), Some("agent-1"));
    let kind = Arc::clone(&agent.kind);
    agent.stop.send(true)?;
    joined(agent.ends).await??;

    let seen = state.seen.lock();
    let registered: Vec<_> = seen
        .iter()
        .filter(|(path, ..)| path == "/register")
        .collect();
    let first = json!({ "resourceIdentifier": "docker-1" });
    let again = json!({ "resourceIdentifier": "docker-1", "previousAgentKey": "key-1" });
    let token = Some("settings-key".to_string());
    assert_eq!(registered.len(), 2);
    assert_eq!((&registered[0].1, &registered[0].2), (&first, &token));
    assert_eq!((&registered[1].1, &registered[1].2), (&again, &token));
    // Three refusals ended the identity, at most one more was already on its way.
    let after = &seen[reset_at..];
    let refused = after
        .iter()
        .filter(|(_, body, _)| body["agentKey"] == "key-1");
    assert!((3..=4).contains(&refused.count()));
    // The key of the settings goes with a registration alone.
    assert!(seen
        .iter()
        .all(|(path, _, token)| (path == "/register") == token.is_some()));
    let (path, body, _) = seen.last().ok_or("nothing sent")?;
    assert_eq!(
        (path.as_str(), &body["agentKey"]),
        ("/disconnect", &json!("key-3"))
    );
    let identities = kind.identities.lock().clone();
    let expected = [None, Some("key-1"), None, Some("key-3")];
    assert_eq!(identities, expected.map(|key| key.map(str::to_string)));
    assert!(logs.text()?.contains("OneUptime rejected this agent's identity 3 times in a row (it was reset or replaced); registering again."));
    Ok(())
}
