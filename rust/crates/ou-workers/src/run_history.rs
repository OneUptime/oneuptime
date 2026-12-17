//! [`ValkeyRunRecorder`]: how each scheduled job's runs end, kept where Node
//! keeps them and as Node writes them (`ScheduledJobRuns.record`), so
//! OneUptime Health reads one history whichever server ran the job.
//!
//! Each job has a hash, `scheduled-job-run:<job>`, kept five weeks from its
//! last run: `attemptedAt` and `outcome` for every run; for a run that ran,
//! `startedAt`, `finishedAt`, `durationMs` and `skipsInARow` = 0, then
//! `succeededAt` and `failuresInARow` = 0 for a success, or `failuresInARow`
//! counted up, `failedAt` and `error` (the first line of the error, without
//! the secrets Node's log redaction takes out, cut at 300 characters) for a
//! failure; `skipsInARow` counted up for a skipped one. A success whose job
//! said what it did also keeps `recordsProcessed` and `summary` (Node's
//! history has no such fields; its readers leave them alone), so a job that
//! never finds anything to do can be told from one that works.
//! `scheduled-job-runs-since` says since when runs are recorded: set by the
//! first run, and kept 90 days from the last. Times are ISO 8601 in UTC, to
//! the millisecond.

use crate::execution::{ScheduledJobOutcome, ScheduledJobRunRecord, ScheduledJobRunRecorder};
use chrono::{DateTime, SecondsFormat, Utc};
use fred::clients::Client;
use fred::interfaces::LuaInterface;
use ou_log_redaction::{describe_run_error as shared_describe_run_error, redact_error_summary};

/// The prefix of a job's record (`RECORD_KEY_PREFIX`).
pub const RECORD_KEY_PREFIX: &str = "scheduled-job-run:";

/// The key saying since when runs are recorded (`RECORDS_SINCE_KEY`).
pub const RECORDS_SINCE_KEY: &str = "scheduled-job-runs-since";

/// How long a job's record is kept after its last run: five weeks.
pub const RECORD_TTL_SECS: u64 = 35 * 24 * 60 * 60;

/// How long [`RECORDS_SINCE_KEY`] is kept after the last run: 90 days.
pub const RECORDS_SINCE_TTL_SECS: u64 = 90 * 24 * 60 * 60;

/// Node's `MULTI` for a job's record, on its one key: `ARGV` is the start
/// (as `attemptedAt` and `startedAt`), the outcome, the end, the duration in
/// milliseconds, the error, the record's TTL, and for a success what the job
/// said it did: the records it processed and its summary, both empty when it
/// said nothing.
const RECORD_RUN: &str = r#"
redis.call('HSET', KEYS[1], 'attemptedAt', ARGV[1], 'outcome', ARGV[2])
if ARGV[2] == 'skipped' then
  redis.call('HINCRBY', KEYS[1], 'skipsInARow', 1)
else
  redis.call('HSET', KEYS[1], 'startedAt', ARGV[1], 'finishedAt', ARGV[3], 'durationMs', ARGV[4], 'skipsInARow', '0')
  if ARGV[2] == 'success' then
    redis.call('HSET', KEYS[1], 'succeededAt', ARGV[3], 'failuresInARow', '0')
    if ARGV[7] ~= '' then
      redis.call('HSET', KEYS[1], 'recordsProcessed', ARGV[7], 'summary', ARGV[8])
    else
      redis.call('HDEL', KEYS[1], 'recordsProcessed', 'summary')
    end
  else
    redis.call('HINCRBY', KEYS[1], 'failuresInARow', 1)
    redis.call('HSET', KEYS[1], 'failedAt', ARGV[3], 'error', ARGV[5])
  end
end
redis.call('EXPIRE', KEYS[1], ARGV[6])
return 1
"#;

/// Node's `SET ... EX ... NX` and `EXPIRE` of [`RECORDS_SINCE_KEY`]: `ARGV`
/// is the run's end and the key's TTL.
pub(crate) const RECORD_SINCE: &str = r#"
redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2], 'NX')
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1
"#;

/// [`ScheduledJobRunRecorder`] writing Node's run history to Valkey.
#[derive(Debug, Clone)]
pub struct ValkeyRunRecorder {
    client: Client,
    key_prefix: String,
}

impl ValkeyRunRecorder {
    /// Records through `client`, a connected client of the shared Valkey.
    pub fn new(client: Client) -> Self {
        Self {
            client,
            key_prefix: String::new(),
        }
    }

    /// Puts every key under `prefix`, for tests that share a Valkey.
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.key_prefix = prefix.into();
        self
    }

    /// The key of `job_name`'s record.
    pub fn record_key(&self, job_name: &str) -> String {
        format!("{}{RECORD_KEY_PREFIX}{job_name}", self.key_prefix)
    }

    /// The key saying since when runs are recorded.
    pub fn records_since_key(&self) -> String {
        format!("{}{RECORDS_SINCE_KEY}", self.key_prefix)
    }

    /// Writes how `run` ended, as Node's `ScheduledJobRuns.record` does.
    pub async fn write(&self, run: &ScheduledJobRunRecord) -> Result<(), fred::error::Error> {
        let started = iso(run.started_at);
        let finished = iso(run.finished_at);
        let took = (run.finished_at - run.started_at).num_milliseconds().max(0);
        let error = describe_run_error(run.error.as_deref());
        let (records, summary) = match &run.done {
            Some(done) => (
                done.records_processed.to_string(),
                describe_run_summary(&done.summary),
            ),
            None => (String::new(), String::new()),
        };
        let record: Vec<String> = vec![
            started,
            outcome_word(run.outcome).to_string(),
            finished.clone(),
            took.to_string(),
            error,
            RECORD_TTL_SECS.to_string(),
            records,
            summary,
        ];
        self.client
            .eval::<(), _, _, _>(RECORD_RUN, vec![self.record_key(&run.job_name)], record)
            .await?;
        let since: Vec<String> = vec![finished, RECORDS_SINCE_TTL_SECS.to_string()];
        self.client
            .eval::<(), _, _, _>(RECORD_SINCE, vec![self.records_since_key()], since)
            .await
    }

    async fn write_or_say(self, run: ScheduledJobRunRecord) {
        match self.write(&run).await {
            Ok(()) => {}
            Err(err) => tracing::debug!(
                "Could not record how a run of the scheduled job {} ended: {err}",
                run.job_name
            ),
        }
    }
}

impl ScheduledJobRunRecorder for ValkeyRunRecorder {
    /// Writes the record in the background: a run never waits for its
    /// history, and one that cannot be written is let go, as Node lets it go.
    fn record(&self, record: ScheduledJobRunRecord) {
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(self.clone().write_or_say(record))),
            Err(_) => tracing::debug!("Could not record how a run of the scheduled job {} ended: no runtime to write it on", record.job_name),
        }
    }
}

/// The word Node's history keeps for `outcome` (`ScheduledJobOutcome`).
pub fn outcome_word(outcome: ScheduledJobOutcome) -> &'static str {
    match outcome {
        ScheduledJobOutcome::Success => "success",
        ScheduledJobOutcome::Failed => "failed",
        ScheduledJobOutcome::TimedOut => "timed-out",
        ScheduledJobOutcome::Skipped => "skipped",
    }
}

/// `toISOString()`: UTC, to the millisecond.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a record keeps of a run's error (`describeRunError`): delegates to
/// `ou_log_redaction::describe_run_error` so every Node log-redaction rule
/// (including multi-line PEM private key blocks, escaped JSON, `"code"`
/// members, and quoted internal keys) runs *before* taking the first
/// non-blank line and truncating to 300 characters (`#14096`).
pub fn describe_run_error(error: Option<&str>) -> String {
    shared_describe_run_error(error)
}

/// What a record keeps of a success's summary: its first line, without the
/// secrets the log redaction takes out, cut at 300 characters.
pub fn describe_run_summary(summary: &str) -> String {
    redact_error_summary(Some(summary), RUN_SUMMARY_MAX_LEN, "")
}

/// The longest summary a record keeps.
const RUN_SUMMARY_MAX_LEN: usize = 300;

/// Redacts and summarizes an error string using `ou_log_redaction::redact_error_summary`
/// with a custom character cap and empty-input fallback (`#14096`).
pub fn describe_run_error_with_limit(
    error: Option<&str>,
    max_length: usize,
    fallback: &str,
) -> String {
    redact_error_summary(error, max_length, fallback)
}
