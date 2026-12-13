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
//! failure; `skipsInARow` counted up for a skipped one. `scheduled-job-runs-since`
//! says since when runs are recorded: set by the first run, and kept 90 days
//! from the last. Times are ISO 8601 in UTC, to the millisecond.

use crate::execution::{ScheduledJobOutcome, ScheduledJobRunRecord, ScheduledJobRunRecorder};
use chrono::{DateTime, SecondsFormat, Utc};
use fred::clients::Client;
use fred::interfaces::LuaInterface;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// The prefix of a job's record (`RECORD_KEY_PREFIX`).
pub const RECORD_KEY_PREFIX: &str = "scheduled-job-run:";

/// The key saying since when runs are recorded (`RECORDS_SINCE_KEY`).
pub const RECORDS_SINCE_KEY: &str = "scheduled-job-runs-since";

/// How long a job's record is kept after its last run: five weeks.
pub const RECORD_TTL_SECS: u64 = 35 * 24 * 60 * 60;

/// How long [`RECORDS_SINCE_KEY`] is kept after the last run: 90 days.
pub const RECORDS_SINCE_TTL_SECS: u64 = 90 * 24 * 60 * 60;

/// The most of an error's first line a record keeps (`ERROR_MAX_LENGTH`).
const ERROR_MAX_LENGTH: usize = 300;

/// What stands for a secret taken out of a text (`REDACTED`).
const REDACTED: &str = "[REDACTED]";

/// Node's `MULTI` for a job's record, on its one key: `ARGV` is the start
/// (as `attemptedAt` and `startedAt`), the outcome, the end, the duration in
/// milliseconds, the error, and the record's TTL.
const RECORD_RUN: &str = r#"
redis.call('HSET', KEYS[1], 'attemptedAt', ARGV[1], 'outcome', ARGV[2])
if ARGV[2] == 'skipped' then
  redis.call('HINCRBY', KEYS[1], 'skipsInARow', 1)
else
  redis.call('HSET', KEYS[1], 'startedAt', ARGV[1], 'finishedAt', ARGV[3], 'durationMs', ARGV[4], 'skipsInARow', '0')
  if ARGV[2] == 'success' then
    redis.call('HSET', KEYS[1], 'succeededAt', ARGV[3], 'failuresInARow', '0')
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
const RECORD_SINCE: &str = r#"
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
        let record: Vec<String> = vec![
            started,
            outcome_word(run.outcome).to_string(),
            finished.clone(),
            took.to_string(),
            error,
            RECORD_TTL_SECS.to_string(),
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
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a record keeps of a run's error (`describeRunError`): its first line
/// that is not blank, without the secrets Node's log redaction takes out,
/// cut at 300 characters.
pub fn describe_run_error(error: Option<&str>) -> String {
    let first_line = error
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("An error with no message");
    let redacted = redact_log_string(first_line);
    if redacted.chars().count() > ERROR_MAX_LENGTH {
        let kept: String = redacted.chars().take(ERROR_MAX_LENGTH).collect();
        format!("{kept}...")
    } else {
        redacted
    }
}

/// The text of each of a match's groups, `""` for one that did not take part.
type Groups<'a> = [&'a str];

/// What a rule puts in place of a match.
type Replace = fn(&Groups<'_>) -> String;

struct Rule {
    regex: Regex,
    replace: Replace,
}

/// The words a secret's name holds (`TEXT_SECRET_WORDS`), within a name of
/// up to 40 more characters each side (`KEY_PREFIX`, `KEY_SUFFIX`).
const SECRET_NAME: &str = r"[A-Za-z0-9_.-]{0,40}(?:password|passwd|passphrase|secret|token|credential|credentials|authorization|cookie|api[_-]?key|private[_-]?key|access[_-]?key|assertion|attestation|signature|raw[_-]?id|client[_-]?data[_-]?json|authenticator[_-]?data|user[_-]?handle|two[_-]?factor[_-]?secret|code[_-]?verifier|cluster[_-]?key|agent[_-]?key|runner[_-]?key|probe[_-]?key|ingestion[_-]?key|license[_-]?key)[A-Za-z0-9_.-]{0,40}";

/// Node's string rules (`STRING_REDACTION_RULES`) that need no look-around,
/// in Node's order; the JWT rule without its look-behind. Not here: the rules
/// for JSON text stringified again, `"code"` members, and PEM key blocks.
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rules: [(String, Replace); 14] = [
        (
            r"(?i)(?-u:\b)(Bearer|Basic|Token)\s+([A-Za-z0-9._~+/=-]{8,})".to_string(),
            scheme_and_token,
        ),
        (
            format!(r#"(?i)"({SECRET_NAME})"(\s*:\s*)"(?:[^"\\]|\\.)*""#),
            json_member,
        ),
        (
            format!(r#"(?i)"({SECRET_NAME})"(\s*:\s*)-?[0-9]+(?:\.[0-9]+)?"#),
            json_member,
        ),
        (
            format!(
                r#"(?i)(?-u:\b)({SECRET_NAME})(\s*[=:]\s*)(?:"[^"]*"|'[^']*'|(?:Bearer|Basic|Token)\s+[^\s,;&)\]}}"']+|[^\s,;&)\]}}"']+)"#
            ),
            name_and_separator,
        ),
        (
            r#"(?i)(?-u:\b)(code|pin|otp|totp)(=)[^\s&#"'<>]+"#.to_string(),
            name_and_separator,
        ),
        (
            r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}".to_string(),
            whole,
        ),
        (r"(?i)(?-u:\b)xox[abeprs]-[A-Za-z0-9-]{8,}".to_string(), whole),
        (r"(?i)(?-u:\b)xapp-[A-Za-z0-9-]{8,}".to_string(), whole),
        (
            r"(?-u:\b)(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}(?-u:\b)|(?-u:\b)github_pat_[A-Za-z0-9_]{20,}(?-u:\b)".to_string(),
            whole,
        ),
        (
            r"(?-u:\b)(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}(?-u:\b)".to_string(),
            whole,
        ),
        (r"(?-u:\b)AIza[0-9A-Za-z_-]{35}(?-u:\b)".to_string(), whole),
        (
            r"(?i)(?-u:\b)(ouca_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}_)[0-9a-f]{64}(?-u:\b)".to_string(),
            kept_prefix,
        ),
        (r"(/bot)[0-9]{5,}:[A-Za-z0-9_-]{20,}".to_string(), kept_prefix),
        (
            r"(?i)(?-u:\b)([a-z][a-z0-9+.-]{0,63}://)([^\s/:@]+):[^\s/@]+@".to_string(),
            url_credentials,
        ),
    ];
    rules
        .into_iter()
        .filter_map(|(pattern, replace)| {
            Regex::new(&pattern)
                .ok()
                .map(|regex| Rule { regex, replace })
        })
        .collect()
});

/// How many string rules there are: each compiles.
pub fn redaction_rule_count() -> usize {
    RULES.len()
}

/// `text` without the secrets Node's `redactLogString` takes out of it, as
/// far as [`RULES`] go.
fn redact_log_string(text: &str) -> String {
    RULES
        .iter()
        .fold(text.to_string(), |text, rule| apply(rule, &text))
}

fn apply(rule: &Rule, text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut copied = 0;
    for found in rule.regex.captures_iter(text) {
        let groups: Vec<&str> = (0..found.group_len())
            .map(|index| {
                found
                    .get_group(index)
                    .and_then(|span| text.get(span.range()))
                    .unwrap_or_default()
            })
            .collect();
        let span = found
            .get_match()
            .map_or(copied..copied, |found| found.range());
        redacted.push_str(text.get(copied..span.start).unwrap_or_default());
        redacted.push_str(&(rule.replace)(&groups));
        copied = span.end;
    }
    redacted.push_str(text.get(copied..).unwrap_or_default());
    redacted
}

fn group<'a>(groups: &Groups<'a>, index: usize) -> &'a str {
    groups.get(index).copied().unwrap_or_default()
}

/// `Bearer <token>`, redacted where the token holds a digit or a separator,
/// so the scheme words still read as English.
fn scheme_and_token(groups: &Groups<'_>) -> String {
    let token = group(groups, 2);
    if token.contains(|c: char| c.is_ascii_digit() || "._~+/=-".contains(c)) {
        format!("{} {REDACTED}", group(groups, 1))
    } else {
        group(groups, 0).to_string()
    }
}

fn json_member(groups: &Groups<'_>) -> String {
    format!("\"{}\"{}\"{REDACTED}\"", group(groups, 1), group(groups, 2))
}

fn name_and_separator(groups: &Groups<'_>) -> String {
    format!("{}{}{REDACTED}", group(groups, 1), group(groups, 2))
}

fn whole(_groups: &Groups<'_>) -> String {
    REDACTED.to_string()
}

fn kept_prefix(groups: &Groups<'_>) -> String {
    format!("{}{REDACTED}", group(groups, 1))
}

fn url_credentials(groups: &Groups<'_>) -> String {
    format!("{}{}:{REDACTED}@", group(groups, 1), group(groups, 2))
}
