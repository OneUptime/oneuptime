//! One job, from the answer that handed it out to the report OneUptime stored (Node's
//! `JobLoop.ts`: `runStep`, `JobLease` and `deliverResult`).

use super::ingest::{IngestCall, IngestOutcomeKind, IngestResponse, ANSWER_LIMIT};
use super::session::AgentIdentity;
use super::AiAgent;
use async_trait::async_trait;
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{interval_at, sleep_until, Instant, MissedTickBehavior};
use tracing::{debug, error, info, warn};

/// How long a job stays the agent's after OneUptime last confirmed it.
const LEASE: Duration = Duration::from_secs(30);

/// How long OneUptime has to confirm, right before a command starts, that it still may.
const START_CHECK_LIMIT: Duration = Duration::from_secs(5);

/// How long it has to confirm it while the command runs.
const RENEWAL_LIMIT: Duration = Duration::from_secs(10);

/// How often a report is sent before the agent gives it up.
const REPORT_ATTEMPTS: u32 = 6;

/// How long the agent waits before it sends a report again: this long, then twice as long each
/// time.
const FIRST_REPORT_RETRY: Duration = Duration::from_millis(500);

/// A report larger than this is sent compressed.
const COMPRESS_ABOVE_BYTES: usize = 1024;

/// Most characters of OneUptime's reason the agent repeats.
const MAX_REASON_CHARS: usize = 500;

/// What JavaScript's `encodeURIComponent` leaves as it is.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// What came of a job, as OneUptime stores it. It reads from it whether the command ran: an exit
/// code or any output means that it did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct JobReport {
    pub(crate) success: bool,
    /// What the command printed; empty when it never started.
    pub(crate) output: String,
    /// `None` when it never started, or did not end by itself.
    pub(crate) exit_code: Option<i32>,
    pub(crate) error_message: Option<String>,
}

impl JobReport {
    /// The command never started, and why.
    pub(crate) fn never_started(reason: String) -> Self {
        Self {
            error_message: Some(reason),
            ..Self::default()
        }
    }

    fn body(&self) -> Value {
        let mut body = json!({ "success": self.success, "output": self.output });
        if let Some(code) = self.exit_code {
            body["exitCode"] = json!(code);
        }
        if let Some(message) = &self.error_message {
            body["errorMessage"] = json!(message);
        }
        body
    }
}

/// Whether OneUptime wants a command stopped that has already started. It is left to finish;
/// one that has not changed anything yet can ask before it does.
#[derive(Debug, Clone)]
pub(crate) struct StopRequest(watch::Receiver<Option<String>>);

impl StopRequest {
    /// For what runs without a job of OneUptime's.
    pub(crate) fn never() -> Self {
        Self(watch::channel(None).1)
    }

    /// What `request` holds, now and later.
    #[cfg(test)]
    pub(crate) fn of(request: &watch::Sender<Option<String>>) -> Self {
        Self(request.subscribe())
    }

    /// OneUptime's reason, once it wants the command stopped.
    pub(crate) fn reason(&self) -> Option<String> {
        self.0.borrow().clone()
    }

    /// Ends once it does.
    pub(crate) async fn given(&self) {
        let mut request = self.0.clone();
        if request.wait_for(Option::is_some).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// A command nothing the agent knows speaks against.
#[async_trait]
pub(crate) trait ReadyCommand: Send + Sync {
    /// The command as a person reads it, for the log.
    fn shown(&self) -> String;

    /// Whether it only reads, or how much it changes, for the log.
    fn tier(&self) -> &str;

    /// Runs it and says what came of it.
    async fn run(&self, stop: StopRequest) -> JobReport;
}

/// The agent's hold on a job, as far as OneUptime confirmed it.
#[derive(Debug, Clone, Copy)]
struct Lease {
    /// On the agent's own clock, counted from when it asked.
    until: Instant,
    /// OneUptime said that the job is no longer the agent's.
    is_lost: bool,
}

/// One job at work.
struct Job<'a> {
    agent: &'a AiAgent,
    identity: &'a Arc<AgentIdentity>,
    id: &'a str,
    lease: Mutex<Lease>,
    stop_request: watch::Sender<Option<String>>,
}

impl AiAgent {
    /// Does one job: runs its command unless something speaks against it, keeps the job the
    /// agent's meanwhile, and reports what came of it.
    pub(super) async fn do_job(
        &self,
        identity: &Arc<AgentIdentity>,
        raw: &Value,
        stop: &watch::Receiver<bool>,
    ) {
        let Some(id) = raw.get("jobId").and_then(Value::as_str) else {
            return;
        };
        let job = Job {
            agent: self,
            identity,
            id,
            lease: Mutex::new(Lease {
                until: Instant::now() + LEASE,
                is_lost: false,
            }),
            stop_request: watch::Sender::new(None),
        };
        self.health.set_running_job(Some(id.to_string()));
        let work = async {
            let report = job.run(raw, stop).await;
            job.deliver(&report).await;
        };
        tokio::select! {
            () = work => {}
            never = job.keep_renewing() => match never {},
        }
        self.health.set_running_job(None);
    }
}

impl Job<'_> {
    /// Runs the job's command, or says why it did not start.
    async fn run(&self, raw: &Value, stop: &watch::Receiver<bool>) -> JobReport {
        let (job_id, words) = (self.id, &self.agent.words);
        let command = match self.agent.kind.prepare(self.identity, raw) {
            Ok(command) => command,
            Err(refusal) => {
                warn!(job_id, "Refused a command. {refusal}");
                return JobReport::never_started(refusal);
            }
        };
        let is_stopping = || *stop.borrow();
        let speaks_against = if is_stopping() {
            Some(words.not_run_while_stopping.clone())
        } else {
            self.check_start().await
        };
        let speaks_against =
            speaks_against.or_else(|| is_stopping().then(|| words.not_run_while_stopping.clone()));
        if let Some(reason) = speaks_against {
            warn!(job_id, "{reason}");
            return JobReport::never_started(reason);
        }
        let origin = raw.get("origin").and_then(Value::as_str);
        info!(job_id, origin, tier = command.tier(), "Running a command");
        debug!(job_id, command = %command.shown(), "Command");
        command
            .run(StopRequest(self.stop_request.subscribe()))
            .await
    }

    /// Asks OneUptime right before the command starts whether it still may, which also tells
    /// OneUptime that it does. The reason when it may not.
    async fn check_start(&self) -> Option<String> {
        let sent = Instant::now();
        let answer = self.renew(START_CHECK_LIMIT).await;
        self.note_renewal(&answer, sent);
        let did_not_run = &self.agent.words.did_not_run;
        if let Some(reason) = stop_reason(&answer) {
            return Some(format!(
                "{did_not_run}: when it was about to start, OneUptime said to stop: {reason}"
            ));
        }
        match answer.kind {
            IngestOutcomeKind::Ok => None,
            IngestOutcomeKind::Transient => {
                warn!(job_id = self.id, answer = %answer.message, "Could not tell OneUptime the command is starting; running it anyway.");
                None
            }
            _ => Some(format!("{did_not_run}: when it was about to start, OneUptime answered that the job is no longer this agent's (its lease lapsed, or it already ended).")),
        }
    }

    async fn renew(&self, limit: Duration) -> IngestResponse {
        let body = AiAgent::signed(self.identity, json!({}));
        let call = IngestCall::new(self.path("heartbeat"), body).within(limit);
        self.agent.ingest.post(call).await
    }

    fn path(&self, action: &str) -> String {
        format!(
            "/job/{}/{action}",
            utf8_percent_encode(self.id, PATH_SEGMENT)
        )
    }

    /// Takes down what OneUptime said of the job when asked at `sent`.
    fn note_renewal(&self, answer: &IngestResponse, sent: Instant) {
        let mut lease = self.lease.lock();
        match answer.kind {
            IngestOutcomeKind::Ok => lease.until = lease.until.max(sent + LEASE),
            IngestOutcomeKind::Transient => {}
            _ => lease.is_lost = true,
        }
        if answer.kind == IngestOutcomeKind::Auth {
            self.agent.note_answer(self.identity, answer);
        }
    }

    /// Keeps the job the agent's while its command runs and its report is on the way, and takes
    /// down when OneUptime wants the command stopped.
    async fn keep_renewing(&self) -> Infallible {
        let every = self.agent.pace.renew_every;
        let mut turns = interval_at(Instant::now() + every, every);
        turns.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            turns.tick().await;
            if self.lease.lock().is_lost {
                std::future::pending::<()>().await;
            }
            let sent = Instant::now();
            let answer = self.renew(RENEWAL_LIMIT).await;
            self.note_renewal(&answer, sent);
            let job_id = self.id;
            if let Some(reason) = stop_reason(&answer) {
                let is_news = self.stop_request.send_if_modified(|request| {
                    let is_news = request.is_none();
                    request.get_or_insert_with(|| reason.clone());
                    is_news
                });
                if is_news {
                    warn!(job_id, reason, "OneUptime said to stop a command that had already started; it is left to finish, and its result is reported.");
                }
            } else if answer.kind == IngestOutcomeKind::Transient {
                warn!(job_id, answer = %answer.message, "Could not tell OneUptime that the command still runs");
            } else if answer.kind != IngestOutcomeKind::Ok {
                warn!(job_id, answer = %answer.message, "OneUptime says this job is no longer this agent's (its lease lapsed, or it already ended). Its command is left to finish.");
            }
        }
    }

    /// Sends the report until OneUptime has it, for as long as the job is the agent's.
    async fn deliver(&self, report: &JobReport) {
        let job_id = self.id;
        for attempt in 1..=REPORT_ATTEMPTS {
            let answer = self.report(report).await;
            if answer.kind == IngestOutcomeKind::Ok {
                let is_refused = answer
                    .body
                    .as_ref()
                    .is_some_and(|body| body.get("accepted") == Some(&json!(false)));
                if is_refused {
                    warn!(job_id, "OneUptime did not store this job's result: the job is no longer this agent's (typically its lease lapsed and it was timed out).");
                } else {
                    info!(
                        job_id,
                        success = report.success,
                        exit_code = report.exit_code,
                        "Delivered a command result"
                    );
                }
                return;
            }
            if answer.kind != IngestOutcomeKind::Transient {
                warn!(job_id, answer = %answer.message, "OneUptime refused this job's result");
                if answer.kind == IngestOutcomeKind::Auth {
                    self.agent.note_answer(self.identity, &answer);
                }
                return;
            }
            if attempt == REPORT_ATTEMPTS {
                break;
            }
            let asked = answer.retry_after.unwrap_or_default();
            let wait = asked.max(FIRST_REPORT_RETRY * 2u32.pow(attempt - 1));
            warn!(job_id, answer = %answer.message, "Delivering this job's result failed (attempt {attempt} of {REPORT_ATTEMPTS}); retrying in {}s.", wait.as_secs_f64());
            if !self.wait_while_held(wait).await {
                error!(job_id, "Could not deliver this job's result, and the job is no longer this agent's; OneUptime will time the job out.");
                return;
            }
        }
        error!(job_id, "Could not deliver this job's result after {REPORT_ATTEMPTS} attempts; OneUptime will time the job out.");
    }

    /// Waits before the report is sent again: `false` as soon as the job is no longer the
    /// agent's.
    async fn wait_while_held(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        loop {
            let (lease, now) = (*self.lease.lock(), Instant::now());
            if lease.is_lost || now >= lease.until {
                return false;
            }
            if now >= until {
                return true;
            }
            sleep_until(until.min(lease.until)).await;
        }
    }

    /// Sends the report once: compressed when it is large, and as it is to a server that cannot
    /// read it so.
    async fn report(&self, report: &JobReport) -> IngestResponse {
        let body = AiAgent::signed(self.identity, report.body());
        let mut call = IngestCall::new(self.path("result"), body).within(ANSWER_LIMIT);
        call.is_compressed = call.body.to_string().len() > COMPRESS_ABOVE_BYTES;
        let answer = self.agent.ingest.post(call.clone()).await;
        if !call.is_compressed || !super::ingest::refused_gzipped_body(&answer) {
            return answer;
        }
        call.is_compressed = false;
        self.agent.ingest.post(call).await
    }
}

/// Why OneUptime wants a command stopped, when its answer says so.
fn stop_reason(answer: &IngestResponse) -> Option<String> {
    let body = answer.body.as_ref()?;
    if body.get("stop") != Some(&json!(true)) {
        return None;
    }
    let reason = answer.text("reason").map(str::trim).unwrap_or_default();
    if reason.is_empty() {
        return Some("OneUptime said to stop this command.".to_string());
    }
    Some(reason.chars().take(MAX_REASON_CHARS).collect())
}
