//! One claimed job, from the question whether it is still wanted to the delivery of its result.
//!
//! The agent has a job for as long as its lease lasts, which each heartbeat renews. That goes on
//! in the background until the result is delivered: neither a long command nor a result that has
//! to be sent again costs the agent the job.

use super::{
    ClaimedK8sJob, IngestOutcomeKind, IngestResponse, K8sAgentPosture, K8sAiCredentials,
    K8sAiIngestClient, KubectlExecResult, KubectlExecutor,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::{interval_at, sleep, timeout, Instant, MissedTickBehavior};
use tracing::{error, info, warn};

/// How often a result is sent at most.
const MAX_RESULT_SUBMIT_ATTEMPTS: u32 = 6;

/// The longest pause before a result is sent again, unless OneUptime asks for a longer one.
const LONGEST_RESULT_PAUSE: Duration = Duration::from_secs(8);

const NOT_RUN_STOPPED: &str = "The Kubernetes AI agent did not run this command: when it was about to start, OneUptime said to stop";

const NOT_RUN_LEASE_LOST: &str = "The Kubernetes AI agent did not run this command: when it was about to start, OneUptime answered that the job is no longer this agent's (its lease lapsed, or it already ended).";

const NOT_RUN_SHUTTING_DOWN: &str = "The Kubernetes AI agent did not run this command: it was shutting down (a restart or a chart upgrade). Try again in a minute.";

/// How long things take around a job; tests wait less.
#[derive(Debug, Clone, Copy)]
pub(super) struct JobPace {
    /// How long a job is the agent's after it was claimed or its lease was renewed.
    pub(super) lease: Duration,
    /// How often the lease is renewed.
    pub(super) renew_every: Duration,
    /// How long OneUptime may take to say whether a command is still wanted. Without an answer
    /// the command runs, while the job is still the agent's.
    pub(super) start_answer_within: Duration,
    /// The first pause before a result is sent again; each further one is twice as long.
    pub(super) first_result_pause: Duration,
}

impl Default for JobPace {
    fn default() -> Self {
        Self {
            lease: Duration::from_secs(30),
            renew_every: Duration::from_secs(10),
            start_answer_within: Duration::from_secs(5),
            first_result_pause: Duration::from_millis(500),
        }
    }
}

/// What the agent knows of its hold on a job.
#[derive(Debug)]
struct Lease {
    lasts_until: Instant,
    /// OneUptime answered that the job is not this agent's any more.
    is_lost: bool,
    /// Why OneUptime said to stop, as it said first.
    stop_reason: Option<String>,
    has_started: bool,
}

impl Lease {
    /// Takes in what OneUptime answered to a heartbeat that was sent at `sent_at`.
    fn heard(&mut self, job_id: &str, sent_at: Instant, lasts: Duration, answer: &IngestResponse) {
        let (status, said) = (answer.status, answer.message.as_str());
        match answer.kind {
            IngestOutcomeKind::Ok => {
                self.lasts_until = self.lasts_until.max(sent_at + lasts);
                let Some(reason) = stop_reason(answer).filter(|_| self.stop_reason.is_none())
                else {
                    return;
                };
                if self.has_started {
                    warn!(
                        job_id,
                        reason,
                        "OneUptime said to stop a kubectl that had already started; it is left to finish, and its result is reported"
                    );
                }
                self.stop_reason = Some(reason);
            }
            IngestOutcomeKind::Transient => {
                warn!(
                    job_id,
                    ?status,
                    said,
                    "k8s-ai periodic job heartbeat failed"
                );
            }
            // A job that ended or was given up, another agent's, or a key that was refused.
            IngestOutcomeKind::Auth | IngestOutcomeKind::ApiMissing | IngestOutcomeKind::Other => {
                if !self.is_lost {
                    warn!(
                        job_id,
                        ?status,
                        said,
                        "OneUptime says that a job is no longer this agent's"
                    );
                }
                self.is_lost = true;
            }
        }
    }
}

/// Why OneUptime says to stop, where its answer to a heartbeat says so.
fn stop_reason(answer: &IngestResponse) -> Option<String> {
    let body = answer.body.as_ref()?;
    if body.get("stop") != Some(&Value::Bool(true)) {
        return None;
    }
    let reason = body.get("reason").and_then(Value::as_str).map(str::trim);
    Some(match reason {
        None | Some("") => "OneUptime said to stop this command.".to_string(),
        Some(reason) => reason.chars().take(500).collect(),
    })
}

/// Runs the jobs that an agent has claimed.
#[derive(Debug)]
pub(super) struct JobRunner {
    pub(super) client: K8sAiIngestClient,
    pub(super) agent: K8sAiCredentials,
    pub(super) agent_version: String,
    pub(super) posture: K8sAgentPosture,
    pub(super) pace: JobPace,
    /// How often the agent says that it is there, also while a job runs.
    pub(super) agent_heartbeat_every: Duration,
}

impl JobRunner {
    /// Runs `job`, or does not where it may not, and reports what came of it.
    pub(super) async fn run(
        self: &Arc<Self>,
        executor: &KubectlExecutor,
        job: &ClaimedK8sJob,
        is_shutting_down: bool,
    ) {
        let lease = Arc::new(Mutex::new(Lease {
            lasts_until: Instant::now() + self.pace.lease,
            is_lost: false,
            stop_reason: None,
            has_started: false,
        }));
        // Ends with this function: no heartbeat that is still on its way is waited for.
        let mut renewing = JoinSet::new();
        renewing.spawn(Arc::clone(self).renew(job.job_id.clone(), Arc::clone(&lease)));
        let result = if is_shutting_down {
            KubectlExecResult::not_run(NOT_RUN_SHUTTING_DOWN)
        } else {
            self.run_kubectl(executor, job, &lease).await
        };
        self.deliver(&job.job_id, &result, &lease).await;
    }

    /// Runs kubectl, unless the agent refuses the command or OneUptime does not want it any more.
    async fn run_kubectl(
        &self,
        executor: &KubectlExecutor,
        job: &ClaimedK8sJob,
        lease: &Mutex<Lease>,
    ) -> KubectlExecResult {
        if let Err(refusal) = executor.validate_job(job) {
            return KubectlExecResult::not_run(refusal);
        }
        let within = self.pace.start_answer_within;
        let asked = self.ask(&job.job_id, lease);
        if timeout(within, asked).await.is_err() {
            warn!(
                job_id = job.job_id,
                "OneUptime did not say in time whether a command is still wanted; running it"
            );
        }
        let refusal = {
            let mut lease = lease.lock();
            lease.has_started = !lease.is_lost && lease.stop_reason.is_none();
            match &lease.stop_reason {
                _ if lease.is_lost => Some(NOT_RUN_LEASE_LOST.to_string()),
                Some(reason) => Some(format!("{NOT_RUN_STOPPED}: {reason}")),
                None => None,
            }
        };
        match refusal {
            Some(refusal) => {
                warn!(
                    job_id = job.job_id,
                    refusal, "did not run a kubectl command"
                );
                KubectlExecResult::not_run(refusal)
            }
            None => executor.execute(job).await,
        }
    }

    /// Asks OneUptime whether the job is still the agent's, which renews its lease.
    async fn ask(&self, job_id: &str, lease: &Mutex<Lease>) {
        let sent_at = Instant::now();
        let answer = self.client.job_heartbeat(&self.agent, job_id).await;
        lease
            .lock()
            .heard(job_id, sent_at, self.pace.lease, &answer);
    }

    /// Renews the lease of a job again and again. One heartbeat without an answer keeps no other
    /// waiting.
    async fn renew(self: Arc<Self>, job_id: String, lease: Arc<Mutex<Lease>>) {
        let every = self.pace.renew_every;
        let mut turns = interval_at(Instant::now() + every, every);
        turns.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut told_at = Instant::now();
        let mut asking = JoinSet::new();
        loop {
            tokio::select! {
                _ = turns.tick() => {}
                Some(_) = asking.join_next() => continue,
            }
            if !lease.lock().is_lost {
                let (runner, lease) = (Arc::clone(&self), Arc::clone(&lease));
                let job_id = job_id.clone();
                asking.spawn(async move { runner.ask(&job_id, &lease).await });
            }
            if told_at.elapsed() >= self.agent_heartbeat_every {
                told_at = Instant::now();
                let runner = Arc::clone(&self);
                asking.spawn(async move { runner.tell_that_the_agent_is_there().await });
            }
        }
    }

    async fn tell_that_the_agent_is_there(&self) {
        let told = self
            .client
            .heartbeat(&self.agent, &self.agent_version, &self.posture);
        let answer = told.await;
        if answer.kind != IngestOutcomeKind::Ok {
            warn!(
                status = ?answer.status,
                msg = %answer.message,
                "k8s-ai periodic agent heartbeat failed during job execution"
            );
        }
    }

    /// Sends a result until OneUptime has answered, for as long as the job is the agent's. To send
    /// it twice does no harm: OneUptime takes one result for a job.
    async fn deliver(&self, job_id: &str, result: &KubectlExecResult, lease: &Mutex<Lease>) {
        let mut pause = self.pace.first_result_pause;
        for attempt in 1..=MAX_RESULT_SUBMIT_ATTEMPTS {
            let sent = self.client.submit_job_result(&self.agent, job_id, result);
            let answer = sent.await;
            let (status, said) = (answer.status, answer.message.as_str());
            match answer.kind {
                IngestOutcomeKind::Ok => {
                    let body = answer.body.as_ref();
                    let accepted = body.and_then(|body| body.get("accepted"));
                    if accepted == Some(&Value::Bool(false)) {
                        error!(
                            job_id,
                            attempt,
                            "OneUptime did not keep a job's result: the job is no longer this agent's"
                        );
                    } else {
                        info!(job_id, success = result.success, "delivered a job's result");
                    }
                    return;
                }
                IngestOutcomeKind::Transient => {}
                _ => {
                    warn!(
                        job_id,
                        ?status,
                        said,
                        "k8s-ai job result permanently rejected"
                    );
                    return;
                }
            }
            let asked_for = answer.retry_after_seconds.map(Duration::from_secs);
            let wait = pause.max(asked_for.unwrap_or_default());
            let is_ours = {
                let lease = lease.lock();
                !lease.is_lost && Instant::now() + wait < lease.lasts_until
            };
            if attempt == MAX_RESULT_SUBMIT_ATTEMPTS || !is_ours {
                error!(
                    job_id,
                    attempt,
                    said,
                    "a job's result could not be delivered; OneUptime will time it out"
                );
                return;
            }
            warn!(
                job_id,
                attempt, said, "a job's result was not delivered; sending it again"
            );
            sleep(wait).await;
            pause = (pause * 2).min(LONGEST_RESULT_PAUSE);
        }
    }
}
