//! What every OneUptime AI agent does with OneUptime, whatever it runs beside: it registers and
//! keeps its identity, says that it is alive, asks for work and signs off when it stops (Node's
//! `Agent.ts`). Each of these is a task of its own, so none waits for another: heartbeats keep
//! their pace while the agent waits for work, and while it runs a command.

pub(crate) mod claims;
pub(crate) mod heartbeat;
#[cfg(test)]
pub(crate) mod in_memory;
pub(crate) mod ingest;
pub(crate) mod jobs;
pub(crate) mod pacing;
pub(crate) mod session;
pub(crate) mod status;

use crate::framework::AgentError;
use crate::health::HealthState;
use crate::posture::DEFAULT_PROBE_REFRESH;
use async_trait::async_trait;
use ingest::{Ingest, IngestCall, IngestOutcomeKind, IngestResponse};
use jobs::ReadyCommand;
use serde_json::{json, Value};
use session::{AgentIdentity, Session};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::{info, warn};

/// How long OneUptime has to answer the sign-off.
const SIGN_OFF_LIMIT: Duration = Duration::from_secs(2);

/// What sets one AI agent apart from another for the loop they share.
#[async_trait]
pub(crate) trait AiAgentKind: Send + Sync {
    /// Why it must not register from where it runs now, if so. Asked before each try.
    async fn held_back(&self) -> Option<String> {
        None
    }

    /// What it registers with. The key of its identity before is added to it.
    fn registration(&self) -> Value;

    /// What it says of itself with every heartbeat, next to its identity.
    fn heartbeat(&self) -> Value;

    /// Why OneUptime does not register it, with what a person can do about it.
    fn describe_refusal(&self, refusal: &IngestResponse) -> String;

    /// It has this identity from now on; with `None`, none until it is registered again.
    fn identity_changed(&self, identity: Option<&AgentIdentity>);

    /// The command of a job OneUptime handed out; the reason when this agent does not run it.
    fn prepare(
        &self,
        identity: &AgentIdentity,
        job: &Value,
    ) -> Result<Box<dyn ReadyCommand>, String>;
}

/// The sentences of the agent's log that name it or what it serves.
#[derive(Debug, Clone)]
pub(crate) struct AgentWords {
    /// It is registered.
    pub(crate) connected: String,
    /// The server has no API for this agent.
    pub(crate) api_missing: String,
    /// The server registered it without an id or key.
    pub(crate) no_identity: String,
    /// The refusals that end by themselves: OneUptime's `reason`, and what the agent waits for.
    pub(crate) waits_for: Vec<(&'static str, String)>,
    /// It was refused like that for so long that another agent must have the same identity.
    pub(crate) two_agents: Option<String>,
    /// `The AI agent did not run this command`, for the reason to follow.
    pub(crate) did_not_run: String,
    /// The same, with the reason that the agent is stopping.
    pub(crate) not_run_while_stopping: String,
}

/// How often the agent does what.
#[derive(Debug, Clone)]
pub(crate) struct AgentPace {
    /// The least time between two requests for work.
    pub(crate) claim_every: Duration,
    /// How long it asks OneUptime to hold a request for work.
    pub(crate) claim_wait_seconds: u64,
    pub(crate) heartbeat_every: Duration,
    /// How often it tells OneUptime that a job is still its own, which OneUptime takes for
    /// given for 30 seconds.
    pub(crate) renew_every: Duration,
    /// How long what it is doing has to end once it is told to stop.
    pub(crate) stop_grace: Duration,
    pub(crate) registration: RegistrationPace,
}

/// When the agent tries to register again.
#[derive(Debug, Clone)]
pub(crate) struct RegistrationPace {
    /// After the first try OneUptime did not answer.
    pub(crate) first_retry: Duration,
    /// After each further one.
    pub(crate) retry: Duration,
    /// While another agent is online in its place, unless OneUptime says how long.
    pub(crate) waiting: Duration,
    /// After a refusal only a person can end.
    pub(crate) refused: Duration,
    /// While the agent must not register from where it runs: once each time it looked again.
    pub(crate) held_back: Duration,
    /// How long another agent is online in its place before that is taken for a mistake.
    pub(crate) two_agents_after: Duration,
}

impl Default for RegistrationPace {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_secs(30),
            retry: Duration::from_secs(60),
            waiting: Duration::from_secs(20),
            refused: Duration::from_secs(300),
            held_back: DEFAULT_PROBE_REFRESH,
            two_agents_after: Duration::from_secs(600),
        }
    }
}

/// One agent, as its parts see it.
pub(crate) struct AiAgent {
    kind: Arc<dyn AiAgentKind>,
    ingest: Arc<dyn Ingest>,
    words: AgentWords,
    pace: AgentPace,
    health: Arc<HealthState>,
    session: Session,
}

impl AiAgent {
    pub(crate) fn new(
        kind: Arc<dyn AiAgentKind>,
        ingest: Arc<dyn Ingest>,
        words: AgentWords,
        pace: AgentPace,
        health: Arc<HealthState>,
    ) -> Self {
        Self {
            kind,
            ingest,
            words,
            pace,
            health,
            session: Session::new(),
        }
    }

    /// Runs the agent until it is told to stop, and signs it off. An error when a part of it
    /// ended before that.
    pub(crate) async fn run(self, mut stop: watch::Receiver<bool>) -> Result<(), AgentError> {
        let agent = Arc::new(self);
        let mut parts = JoinSet::new();
        parts.spawn(session::keep_registered(Arc::clone(&agent), stop.clone()));
        parts.spawn(heartbeat::keep_alive(Arc::clone(&agent), stop.clone()));
        parts.spawn(claims::ask_for_work(Arc::clone(&agent), stop.clone()));
        let failed = tokio::select! {
            biased;
            () = stopped(&mut stop) => None,
            Some(ended) = parts.join_next() => Some(ended),
        };
        if let (Some(ended), false) = (failed, *stop.borrow()) {
            let why = ended.err().map(|error| error.to_string());
            let why = why.unwrap_or_else(|| "it ended by itself".to_string());
            return Err(AgentError::Other(format!(
                "a part of the agent failed: {why}"
            )));
        }
        agent.health.set_phase("stopping");
        let all_ended = tokio::time::timeout(agent.pace.stop_grace, async {
            while parts.join_next().await.is_some() {}
        });
        if all_ended.await.is_err() {
            warn!("What the agent was doing did not end in time and was given up; OneUptime ends a command it was running once its time is over.");
            parts.shutdown().await;
        }
        // Last, so that nothing the agent sent before can make it look connected again.
        if let Some(identity) = agent.session.current() {
            agent.sign_off(&identity).await;
        }
        Ok(())
    }

    /// The fields that say which agent a request is from.
    fn signed(identity: &AgentIdentity, mut body: Value) -> Value {
        body["agentId"] = json!(identity.agent_id);
        body["agentKey"] = json!(identity.agent_key);
        body
    }

    async fn register(&self) -> IngestResponse {
        let mut body = self.kind.registration();
        self.note_report(&body);
        if let Some(key) = self.session.last_key() {
            body["previousAgentKey"] = json!(key);
        }
        let call = IngestCall::new("/register", body).with_settings_key();
        self.ingest.post(call).await
    }

    async fn beat(&self, identity: &AgentIdentity) -> IngestResponse {
        let body = self.kind.heartbeat();
        self.note_report(&body);
        let call = IngestCall::new("/heartbeat", Self::signed(identity, body));
        let answer = self.ingest.post(call).await;
        self.note_heartbeat(&answer);
        answer
    }

    async fn claim(&self, identity: &AgentIdentity, wait_seconds: u64) -> IngestResponse {
        let mut body = Self::signed(identity, json!({}));
        if wait_seconds > 0 {
            body["waitSeconds"] = json!(wait_seconds);
        }
        let limit = ingest::ANSWER_LIMIT + Duration::from_secs(wait_seconds);
        let call = IngestCall::new("/claim-next-job", body).within(limit);
        self.ingest.post(call).await
    }

    async fn sign_off(&self, identity: &AgentIdentity) {
        let body = Self::signed(identity, json!({}));
        let call = IngestCall::new("/disconnect", body).within(SIGN_OFF_LIMIT);
        let answer = self.ingest.post(call).await;
        if answer.kind == IngestOutcomeKind::Ok {
            info!("Signed off from OneUptime.");
        } else {
            warn!(answer = %answer.message, "Could not sign off from OneUptime; the agent shows offline once its heartbeats stop.");
        }
    }

    /// Takes down how OneUptime answered `identity`: three refusals in a row end it, and the
    /// agent registers again.
    fn note_answer(&self, identity: &Arc<AgentIdentity>, answer: &IngestResponse) {
        if self.session.note_answer(identity, answer) {
            self.note_error(&answer.message);
            self.health
                .set_api_missing(answer.kind == IngestOutcomeKind::ApiMissing);
            warn!(last_answer = %answer.message, "OneUptime rejected this agent's identity 3 times in a row (it was reset or replaced); registering again.");
        }
    }
}

/// Ends once the agent is told to stop, or nobody can tell it any more.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

#[cfg(test)]
mod tests;
