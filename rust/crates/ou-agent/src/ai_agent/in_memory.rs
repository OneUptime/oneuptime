//! A OneUptime in memory, for the tests of what an AI agent does with it. Under a paused clock a
//! day of it passes at once.

use super::ingest::{classify_ingest_response, Ingest, IngestCall, IngestResponse};
use super::{AgentPace, AgentWords, AiAgent, AiAgentKind, RegistrationPace};
use crate::health::HealthState;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, Instant};

pub(crate) fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// A request OneUptime got: when, since the test began, and what.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) at: Duration,
    pub(crate) path: String,
    pub(crate) body: Value,
    pub(crate) is_compressed: bool,
}

pub(crate) fn answered(status: u16, body: &Value) -> IngestResponse {
    let json = Some("application/json");
    classify_ingest_response(status, json, &body.to_string(), None, None)
}

fn no_work() -> IngestResponse {
    answered(200, &json!({ "job": null }))
}

/// What a test's OneUptime does with a request: after how long it answers, and what.
type Script = dyn Fn(&Seen) -> (Duration, IngestResponse) + Send + Sync;

/// A OneUptime in memory. It registers every agent and takes every heartbeat, unless its script
/// for a path says otherwise.
pub(crate) struct InMemory {
    since: Instant,
    seen: watch::Sender<Vec<Seen>>,
    script: Box<Script>,
}

impl InMemory {
    pub(crate) fn new(
        script: impl Fn(&Seen) -> (Duration, IngestResponse) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            since: Instant::now(),
            seen: watch::Sender::new(Vec::new()),
            script: Box::new(script),
        })
    }

    /// The same, handing out `job` to the first request for work.
    pub(crate) fn with_job(
        job: Value,
        script: impl Fn(&Seen) -> (Duration, IngestResponse) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let job = Mutex::new(Some(job));
        Self::new(move |seen| {
            let is_claim = seen.path == "/claim-next-job";
            let handed_out = is_claim.then(|| job.lock().take()).flatten();
            match handed_out {
                Some(job) => (
                    Duration::from_millis(5),
                    answered(200, &json!({ "job": job })),
                ),
                None => script(seen),
            }
        })
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.borrow().clone()
    }

    pub(crate) fn to(&self, path: &str) -> Vec<Seen> {
        let mut seen = self.seen();
        seen.retain(|seen| seen.path == path);
        seen
    }

    pub(crate) fn times(&self, path: &str) -> Vec<Duration> {
        self.to(path).iter().map(|seen| seen.at).collect()
    }

    /// The first report of a job, once it is there.
    pub(crate) async fn report(&self) -> Result<Value, Box<dyn Error>> {
        let report = |seen: &Seen| seen.path.ends_with("/result");
        let mut all = self.seen.subscribe();
        let all = all.wait_for(|seen| seen.iter().any(report)).await?;
        let first = all.iter().find(|seen| report(seen));
        Ok(first.map(|seen| seen.body.clone()).unwrap_or_default())
    }
}

/// How OneUptime answers what a test says nothing about.
pub(crate) fn usual(seen: &Seen) -> (Duration, IngestResponse) {
    let at_once = Duration::from_millis(5);
    match seen.path.as_str() {
        "/register" => (
            at_once,
            answered(200, &json!({ "agentId": "agent-1", "agentKey": "key-1" })),
        ),
        // Held for as long as the agent asked for.
        "/claim-next-job" => (
            secs(seen.body["waitSeconds"].as_u64().unwrap_or(0)),
            no_work(),
        ),
        _ => (at_once, answered(200, &json!({ "status": "ok" }))),
    }
}

#[async_trait]
impl Ingest for InMemory {
    async fn post(&self, call: IngestCall) -> IngestResponse {
        let seen = Seen {
            at: self.since.elapsed(),
            path: call.path,
            body: call.body,
            is_compressed: call.is_compressed,
        };
        self.seen.send_modify(|all| all.push(seen.clone()));
        let (after, answer) = (self.script)(&seen);
        if after > call.limit {
            sleep(call.limit).await;
            return IngestResponse::unanswered("No answer from OneUptime".to_string());
        }
        sleep(after).await;
        answer
    }
}

pub(crate) fn words() -> AgentWords {
    AgentWords {
        connected: "Connected.".to_string(),
        api_missing: "Upgrade OneUptime.".to_string(),
        no_identity: "No id and key.".to_string(),
        waits_for: vec![(
            "previous_instance_online",
            "Waiting for the agent before".to_string(),
        )],
        two_agents: Some("Two agents have one identity.".to_string()),
        did_not_run: "The AI agent did not run this command".to_string(),
        not_run_while_stopping: "The AI agent did not run this command: it was shutting down."
            .to_string(),
    }
}

/// What an agent does by its defaults.
pub(crate) fn usual_pace() -> AgentPace {
    AgentPace {
        claim_every: secs(3),
        claim_wait_seconds: 25,
        heartbeat_every: secs(30),
        renew_every: secs(10),
        stop_grace: secs(6),
        registration: RegistrationPace::default(),
    }
}

/// What OneUptime is told of `job` when it hands it to an agent of this kind.
pub(crate) async fn told_of(
    kind: Arc<dyn AiAgentKind>,
    job: Value,
) -> Result<Value, Box<dyn Error>> {
    let one_uptime = InMemory::with_job(job, usual);
    let health = Arc::new(HealthState::new("test"));
    let ingest = Arc::clone(&one_uptime) as Arc<dyn Ingest>;
    let agent = AiAgent::new(kind, ingest, words(), usual_pace(), health);
    let (stop, stopped) = watch::channel(false);
    let ends = tokio::spawn(agent.run(stopped));
    let report = tokio::time::timeout(secs(60), one_uptime.report()).await??;
    stop.send(true)?;
    ends.await??;
    Ok(report)
}
