//! Who the agent is to OneUptime: the id and key it was given when it registered, for as long
//! as OneUptime takes them, and registering again once it does not (Node's `Registration.ts`).

use super::ingest::{IngestOutcomeKind, IngestResponse};
use super::{stopped, AgentWords, AiAgent, RegistrationPace};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

/// Refusals in a row, of heartbeats and requests for work together, that end an identity: it
/// was reset, or another agent took its place.
const REJECTIONS_THAT_END_AN_IDENTITY: u32 = 3;

/// The longest wait OneUptime can ask of an agent it did not register.
const MAX_ASKED_WAIT: Duration = Duration::from_secs(300);

/// The same while another agent is online in its place, which ends by itself within minutes.
const MAX_ASKED_WAIT_FOR_ANOTHER: Duration = Duration::from_secs(60);

/// What OneUptime gave the agent when it registered.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AgentIdentity {
    pub(crate) agent_id: String,
    pub(crate) agent_key: String,
    /// The resource in OneUptime it is tied to, once OneUptime knows that one.
    pub(crate) resource_id: Option<String>,
    /// What that one is called there.
    pub(crate) resource_name: Option<String>,
}

impl std::fmt::Debug for AgentIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentIdentity")
            .field("agent_id", &self.agent_id)
            .field("agent_key", &"[REDACTED]")
            .field("resource_id", &self.resource_id)
            .field("resource_name", &self.resource_name)
            .finish()
    }
}

impl AgentIdentity {
    /// The identity in an accepted registration; `None` without both an id and a key.
    fn read(answer: &IngestResponse) -> Option<Self> {
        let text = |name| {
            let value = answer.text(name)?.trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        Some(Self {
            agent_id: text("agentId")?,
            agent_key: text("agentKey")?,
            resource_id: text("resourceId").or_else(|| text("clusterId")),
            resource_name: text("resourceName").or_else(|| text("clusterName")),
        })
    }
}

/// The agent's identity, shared by its parts.
#[derive(Debug)]
pub(crate) struct Session {
    identity: watch::Sender<Option<Arc<AgentIdentity>>>,
    /// Refusals of the present identity in a row.
    rejections: Mutex<u32>,
    /// The key it was given last, which proves that it is the same agent.
    last_key: Mutex<Option<String>>,
}

impl Session {
    pub(crate) fn new() -> Self {
        Self {
            identity: watch::Sender::new(None),
            rejections: Mutex::new(0),
            last_key: Mutex::new(None),
        }
    }

    pub(crate) fn current(&self) -> Option<Arc<AgentIdentity>> {
        self.identity.borrow().clone()
    }

    /// The identity, as soon as there is one.
    pub(crate) async fn registered(&self) -> Arc<AgentIdentity> {
        let mut identity = self.identity.subscribe();
        loop {
            let now = identity.borrow_and_update().clone();
            if let Some(now) = now {
                return now;
            }
            // Never an error: the sender lives as long as `self`.
            let _ = identity.changed().await;
        }
    }

    /// Ends as soon as there is none.
    async fn unregistered(&self) {
        let _ = self.identity.subscribe().wait_for(Option::is_none).await;
    }

    pub(super) fn last_key(&self) -> Option<String> {
        self.last_key.lock().clone()
    }

    fn adopt(&self, identity: AgentIdentity) -> Arc<AgentIdentity> {
        let mut rejections = self.rejections.lock();
        *rejections = 0;
        *self.last_key.lock() = Some(identity.agent_key.clone());
        let identity = Arc::new(identity);
        self.identity.send_replace(Some(Arc::clone(&identity)));
        identity
    }

    /// Takes down how OneUptime answered `identity`: whether that ended it. An answer to an
    /// identity the agent no longer has says nothing about the present one.
    pub(super) fn note_answer(
        &self,
        identity: &Arc<AgentIdentity>,
        answer: &IngestResponse,
    ) -> bool {
        let mut rejections = self.rejections.lock();
        if !self
            .current()
            .is_some_and(|current| Arc::ptr_eq(&current, identity))
        {
            return false;
        }
        if answer.kind == IngestOutcomeKind::Ok {
            *rejections = 0;
        } else if answer.is_rejection() {
            *rejections += 1;
        }
        if *rejections < REJECTIONS_THAT_END_AN_IDENTITY {
            return false;
        }
        *rejections = 0;
        self.identity.send_replace(None);
        true
    }
}

/// Why the agent is not registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// OneUptime did not answer.
    Unanswered,
    /// Another agent is still online in its place, which ends by itself.
    Waiting,
    /// It has been for so long that the two must have been given the same identity.
    TwoAgents,
    /// Something only a person can change.
    Refused,
    /// The server has no API for this agent.
    ApiMissing,
    /// It must not register from where it runs.
    HeldBack,
}

/// What becomes of a registration that did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Retry {
    cause: Cause,
    after: Duration,
    message: String,
}

/// What `answer`, which gave the agent no identity, means and when it asks again
/// (`planRegistrationRetry`).
fn plan_retry(
    answer: &IngestResponse,
    words: &AgentWords,
    pace: &RegistrationPace,
    attempts: &Attempts,
    now: Instant,
    describe_refusal: impl FnOnce(&IngestResponse) -> String,
) -> Retry {
    let asked = answer.retry_after.unwrap_or_default().min(MAX_ASKED_WAIT);
    let reason = answer.text("reason");
    let waits_for = words.waits_for.iter().find(|(why, _)| Some(*why) == reason);
    if let Some((_, waits_for)) = waits_for {
        let since = attempts.waiting_since.unwrap_or(now);
        let is_long = now.saturating_duration_since(since) >= pace.two_agents_after;
        if let (true, Some(two_agents)) = (is_long, &words.two_agents) {
            return Retry {
                cause: Cause::TwoAgents,
                after: pace.refused,
                message: two_agents.clone(),
            };
        }
        let after = answer.retry_after.map_or(pace.waiting, |asked| {
            asked.clamp(Duration::from_secs(1), MAX_ASKED_WAIT_FOR_ANOTHER)
        });
        return Retry {
            cause: Cause::Waiting,
            after,
            message: format!("{waits_for}: {}", answer.said()),
        };
    }
    let (cause, after, message) = match answer.kind {
        IngestOutcomeKind::Transient => (
            Cause::Unanswered,
            if attempts.unanswered == 0 {
                pace.first_retry
            } else {
                pace.retry
            },
            format!("Could not register with OneUptime: {}", answer.message),
        ),
        IngestOutcomeKind::ApiMissing if reason.is_none() => {
            (Cause::ApiMissing, pace.refused, words.api_missing.clone())
        }
        IngestOutcomeKind::Ok => (Cause::Refused, pace.refused, words.no_identity.clone()),
        IngestOutcomeKind::ApiMissing | IngestOutcomeKind::Auth | IngestOutcomeKind::Other => {
            (Cause::Refused, pace.refused, describe_refusal(answer))
        }
    };
    Retry {
        cause,
        after: after.max(asked),
        message,
    }
}

/// What the agent took down since it has no identity.
#[derive(Debug, Default)]
struct Attempts {
    /// Tries in a row OneUptime did not answer.
    unanswered: u32,
    /// Since when another agent was online in its place. A try without an answer in between
    /// does not end that.
    waiting_since: Option<Instant>,
    /// The refusal the log said last: the same one again is no news.
    said: Option<String>,
}

impl Attempts {
    /// Takes down a try that did not register the agent, and says it as far as it is news.
    fn note(&mut self, retry: &Retry, detail: &str, now: Instant) {
        let retry_in_seconds = retry.after.as_secs_f64();
        let message = &retry.message;
        if retry.cause == Cause::Unanswered {
            self.unanswered = self.unanswered.saturating_add(1);
            warn!(retry_in_seconds, "{message}");
            return;
        }
        self.unanswered = 0;
        self.waiting_since = match retry.cause {
            Cause::Waiting | Cause::TwoAgents => self.waiting_since.or(Some(now)),
            _ => None,
        };
        if self.said.as_ref() == Some(message) {
            debug!(retry_in_seconds, "{message}");
            return;
        }
        if matches!(retry.cause, Cause::Waiting | Cause::HeldBack) {
            info!(retry_in_seconds, "{message}");
        } else {
            error!(retry_in_seconds, detail, "{message}");
        }
        self.said = Some(message.clone());
    }
}

/// Registers the agent whenever it has no identity, for as long as it runs.
pub(super) async fn keep_registered(agent: Arc<AiAgent>, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            () = agent.session.unregistered() => {}
        }
        agent.health.set_agent_id(None);
        agent.health.set_phase("registering");
        agent
            .health
            .note_ai_agent(|status| status.registered = false);
        agent.kind.identity_changed(None);
        let mut attempts = Attempts::default();
        loop {
            let held_back = tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                held_back = agent.kind.held_back() => held_back,
            };
            // Not cut short when the agent stops: an identity it is just being given has to be
            // signed off, or the next agent waits until OneUptime takes this one for gone.
            let again_after = match held_back {
                Some(message) => Some(agent.hold_back(message, &mut attempts)),
                None => agent.try_to_register(&mut attempts).await,
            };
            let Some(after) = again_after else {
                break;
            };
            tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                () = tokio::time::sleep(after) => {}
            }
        }
    }
}

impl AiAgent {
    /// Says why the agent does not register now; when to look again.
    fn hold_back(&self, message: String, attempts: &mut Attempts) -> Duration {
        let retry = Retry {
            cause: Cause::HeldBack,
            after: self.pace.registration.held_back,
            message,
        };
        attempts.note(&retry, "", Instant::now());
        self.note_report(&self.kind.heartbeat());
        self.note_error(&retry.message);
        retry.after
    }

    /// Registers once: `None` when that gave the agent its identity, else when to try again.
    async fn try_to_register(&self, attempts: &mut Attempts) -> Option<Duration> {
        let answer = self.register().await;
        if answer.kind == IngestOutcomeKind::Ok {
            if let Some(identity) = AgentIdentity::read(&answer) {
                let identity = self.session.adopt(identity);
                self.kind.identity_changed(Some(&identity));
                self.health.set_agent_id(Some(identity.agent_id.clone()));
                self.health.set_phase("connected");
                self.health.set_api_missing(false);
                self.health
                    .note_ai_agent(|status| status.note_registered(&identity));
                self.health.set_ready(true);
                info!(agent_id = %identity.agent_id, "{}", self.words.connected);
                return None;
            }
        }
        let now = Instant::now();
        let retry = plan_retry(
            &answer,
            &self.words,
            &self.pace.registration,
            attempts,
            now,
            |refusal| self.kind.describe_refusal(refusal),
        );
        attempts.note(&retry, &answer.message, now);
        self.health
            .set_api_missing(retry.cause == Cause::ApiMissing);
        self.note_error(&retry.message);
        Some(retry.after)
    }
}
