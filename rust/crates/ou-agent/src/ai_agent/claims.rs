//! Asking OneUptime for work and doing it, one job at a time (Node's `JobLoop.ts`).

use super::ingest::{IngestOutcomeKind, IngestResponse};
use super::pacing::{next_claim_delay, AdaptiveClaimWait, ClaimEnd};
use super::{stopped, AiAgent};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

/// How many jobs the agent remembers.
const REMEMBERED_JOBS: usize = 256;

/// Asks for work and does it for as long as the agent runs and is registered.
pub(super) async fn ask_for_work(agent: Arc<AiAgent>, mut stop: watch::Receiver<bool>) {
    let mut claims = Claims {
        wait: AdaptiveClaimWait::new(agent.pace.claim_wait_seconds),
        failures: 0,
    };
    let mut recent = RecentJobs::new(REMEMBERED_JOBS);
    loop {
        let identity = tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            identity = agent.session.registered() => identity,
        };
        let sent = Instant::now();
        let wait_seconds = claims.wait.next_wait_seconds(sent);
        let answer = tokio::select! {
            biased;
            // One that OneUptime answers at once may bring a job, which is then told of.
            () = stopped(&mut stop), if wait_seconds > 0 => return,
            answer = agent.claim(&identity, wait_seconds) => answer,
        };
        let end = match job_of(&answer) {
            Some(job) => {
                claims.note_answered();
                agent.note_answer(&identity, &answer);
                let id = job.get("jobId").and_then(Value::as_str);
                if recent.first_seen(id.unwrap_or_default()) {
                    agent.do_job(&identity, &job, &stop).await;
                } else {
                    warn!("OneUptime handed out a job again that this agent has already had; no command runs twice.");
                }
                ClaimEnd::Worked
            }
            None => {
                agent.note_answer(&identity, &answer);
                if answer.kind != IngestOutcomeKind::Ok {
                    agent.note_error(&answer.message);
                }
                claims.note(&answer, wait_seconds, sent, agent.pace.claim_every)
            }
        };
        let every = agent.pace.claim_every;
        let delay = next_claim_delay(every, end, sent.elapsed(), rand::random());
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

/// The job an answer hands out, if any.
fn job_of(answer: &IngestResponse) -> Option<Value> {
    if answer.kind != IngestOutcomeKind::Ok {
        return None;
    }
    let job = answer.body.as_ref()?.get("job")?;
    let has_id = |job: &Value| {
        let id = job.get("jobId").and_then(Value::as_str);
        id.is_some_and(|id| !id.trim().is_empty())
    };
    if job.is_object() && !has_id(job) {
        error!("OneUptime handed out a job without a job id; it cannot be run or reported on.");
    }
    has_id(job).then(|| job.clone())
}

/// The jobs the agent has had, so that one handed out twice is not run twice. All are forgotten
/// once there are more than `cap`.
#[derive(Debug)]
pub(super) struct RecentJobs {
    ids: HashSet<String>,
    cap: usize,
}

impl RecentJobs {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            ids: HashSet::new(),
            cap,
        }
    }

    /// Whether the agent has not had the job `id` since the ids were last forgotten.
    pub(super) fn first_seen(&mut self, id: &str) -> bool {
        let is_new = self.ids.insert(id.to_string());
        if self.ids.len() > self.cap {
            self.ids.clear();
        }
        is_new
    }
}

/// How the requests for work went so far.
struct Claims {
    wait: AdaptiveClaimWait,
    /// Those in a row that were not answered.
    failures: u32,
}

impl Claims {
    fn note_answered(&mut self) {
        if self.failures > 0 {
            info!(
                failed_before = self.failures,
                "OneUptime answers the agent's requests for work again."
            );
        }
        self.failures = 0;
    }

    /// Takes down how a request without a job was answered.
    fn note(
        &mut self,
        answer: &IngestResponse,
        wait_seconds: u64,
        sent: Instant,
        every: Duration,
    ) -> ClaimEnd {
        if answer.kind == IngestOutcomeKind::Ok {
            self.note_answered();
            let asked = answer.body.as_ref();
            let asked = asked.and_then(|body| body.get("pollAfterSeconds")?.as_f64());
            return ClaimEnd::Empty {
                ask_again_after: asked.and_then(|asked| Duration::try_from_secs_f64(asked).ok()),
            };
        }
        if answer.is_rejection() {
            warn!(answer = %answer.message, "OneUptime rejected the job claim");
            return ClaimEnd::Rejected;
        }
        self.failures = self.failures.saturating_add(1);
        let message = format!("Could not ask OneUptime for work: {}", answer.message);
        if self.failures == 1 {
            warn!("{message}");
        } else {
            debug!("{message}");
        }
        let elapsed = sent.elapsed();
        if let Some(now) = self.wait.note_failed(wait_seconds, elapsed, Instant::now()) {
            let after = elapsed.as_secs();
            let every = every.as_secs_f64();
            let then = if now > 0 {
                format!("wait at most {now}s")
            } else {
                format!("ask for no wait at all, every {every}s")
            };
            warn!("A request for work that OneUptime was holding failed after {after}s: a proxy or load balancer between this agent and OneUptime may close requests sooner. For the next hour they {then} ({wait_seconds}s before); set ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS to choose.");
        }
        ClaimEnd::Failed {
            in_a_row: self.failures,
            retry_after: answer.retry_after,
        }
    }
}
