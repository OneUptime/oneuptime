//! Each scheduled job's runs, kept in Valkey as Node keeps them
//! (`ScheduledJobRuns`), so OneUptime Health reads one history whichever
//! server ran the job: the fields, counts and lifetimes Node's
//! `ScheduledJobRuns.ts` writes.

use chrono::{DateTime, Utc};
use fred::prelude::{Builder, Client, ClientLike, Config, KeysInterface, LuaInterface};
use ou_admin::scheduled_jobs::{
    scheduled_job_findings, scheduled_jobs_answer, ScheduledJobsSource, ScheduledJobsUnread,
};
use ou_cache::ValkeyCacheBackend;
use ou_config::setup::InstallKind;
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::{CronOptions, FnJobHandler, JobDictionary, WorkerJobHandler};
use ou_workers::execution::{ScheduledJobOutcome, ScheduledJobRunRecord, ScheduledJobRunRecorder};
use ou_workers::queues::read_worker_queues;
use ou_workers::run_history::{
    describe_run_error, describe_run_error_with_limit, describe_run_summary, outcome_word,
    RECORDS_SINCE_TTL_SECS, RECORD_TTL_SECS,
};
use ou_workers::scheduled_job_records::{PgRegisteredJobRecords, RegisteredJobRecords};
use ou_workers::{PgRunRecorder, ValkeyRunRecorder};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = Fallible<()>;

const STARTED: &str = "2026-12-04T12:00:00.000Z";
const FINISHED: &str = "2026-12-04T12:00:02.500Z";

fn at(iso: &str) -> Fallible<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(iso)?.to_utc())
}

fn run(
    job_name: &str,
    outcome: ScheduledJobOutcome,
    error: Option<&str>,
) -> Fallible<ScheduledJobRunRecord> {
    Ok(ScheduledJobRunRecord {
        job_name: job_name.to_string(),
        outcome,
        started_at: at(STARTED)?,
        finished_at: at(FINISHED)?,
        duration_ms: 2_500,
        error: error.map(str::to_string),
        done: None,
    })
}

/// A client of the test Valkey, and a recorder keeping its keys under a
/// prefix of the test's own; `None` to skip.
async fn recorder() -> Fallible<Option<(Client, ValkeyRunRecorder)>> {
    ou_testkit::trace_everything();
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let client = Builder::from_config(Config::from_url(&url)?).build()?;
    client.init().await?;
    let prefix = format!("ou-workers-test:{}:", uuid::Uuid::new_v4());
    let recorder = ValkeyRunRecorder::new(client.clone()).with_key_prefix(prefix);
    Ok(Some((client, recorder)))
}

async fn hash(client: &Client, key: &str) -> Fallible<BTreeMap<String, String>> {
    let flat: Vec<String> = client
        .eval(
            "return redis.call('HGETALL', KEYS[1])",
            vec![key.to_string()],
            Vec::<String>::new(),
        )
        .await?;
    Ok(flat
        .chunks(2)
        .filter_map(|pair| match pair {
            [field, value] => Some((field.clone(), value.clone())),
            _ => None,
        })
        .collect())
}

fn fields(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(field, value)| (field.to_string(), value.to_string()))
        .collect()
}

async fn forget(client: &Client, keys: Vec<String>) -> TestResult {
    let _: i64 = client.del(keys).await?;
    Ok(())
}

/// A run that succeeded says when, how long it took, and clears the failures
/// in a row; the record is kept five weeks, and since when runs are recorded
/// ninety days.
#[tokio::test]
async fn a_success_is_recorded_as_node_records_it() -> TestResult {
    let (client, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "DataRetention:DeleteOldLogs";
    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    let key = recorder.record_key(job);
    assert!(key.ends_with("scheduled-job-run:DataRetention:DeleteOldLogs"));
    assert_eq!(
        hash(&client, &key).await?,
        fields(&[
            ("attemptedAt", STARTED),
            ("outcome", "success"),
            ("startedAt", STARTED),
            ("finishedAt", FINISHED),
            ("durationMs", "2500"),
            ("skipsInARow", "0"),
            ("succeededAt", FINISHED),
            ("failuresInARow", "0"),
        ])
    );
    let kept: i64 = client.ttl(&key).await?;
    assert!(
        (i64::try_from(RECORD_TTL_SECS)? - 5..=i64::try_from(RECORD_TTL_SECS)?).contains(&kept)
    );
    let since_key = recorder.records_since_key();
    assert!(since_key.ends_with("scheduled-job-runs-since"));
    let since: Option<String> = client.get(&since_key).await?;
    assert_eq!(since.as_deref(), Some(FINISHED));
    let kept: i64 = client.ttl(&since_key).await?;
    assert!(kept > i64::try_from(RECORDS_SINCE_TTL_SECS)? - 5);
    forget(&client, vec![key, since_key]).await
}

/// Failures count up with the first line of their error, a skip counts its
/// own and keeps the last run's times, and a success clears both counts;
/// since when runs are recorded stays the first run's end.
#[tokio::test]
async fn failures_and_skips_count_up_and_a_success_clears_them() -> TestResult {
    let (client, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Certificates:Renew";
    let key = recorder.record_key(job);
    let refused = "connect ECONNREFUSED 10.0.0.4:5432\n    at TCP.onconnect";
    for _ in 0..2 {
        recorder
            .write(&run(job, ScheduledJobOutcome::Failed, Some(refused))?)
            .await?;
    }
    let failed = hash(&client, &key).await?;
    assert_eq!(failed.get("failuresInARow").map(String::as_str), Some("2"));
    assert_eq!(failed.get("failedAt").map(String::as_str), Some(FINISHED));
    assert_eq!(
        failed.get("error").map(String::as_str),
        Some("connect ECONNREFUSED 10.0.0.4:5432")
    );
    assert!(!failed.contains_key("succeededAt"));

    let mut skipped = run(job, ScheduledJobOutcome::Skipped, None)?;
    skipped.started_at = at("2026-12-04T12:01:00.000Z")?;
    skipped.finished_at = skipped.started_at;
    recorder.write(&skipped).await?;
    let after_skip = hash(&client, &key).await?;
    assert_eq!(
        after_skip.get("outcome").map(String::as_str),
        Some("skipped")
    );
    assert_eq!(
        after_skip.get("attemptedAt").map(String::as_str),
        Some("2026-12-04T12:01:00.000Z")
    );
    assert_eq!(after_skip.get("skipsInARow").map(String::as_str), Some("1"));
    assert_eq!(
        after_skip.get("startedAt").map(String::as_str),
        Some(STARTED)
    );

    let mut timed_out = run(
        job,
        ScheduledJobOutcome::TimedOut,
        Some("ran past its time"),
    )?;
    timed_out.finished_at = at("2026-12-04T12:10:00.000Z")?;
    recorder.write(&timed_out).await?;
    let after_timeout = hash(&client, &key).await?;
    assert_eq!(
        after_timeout.get("outcome").map(String::as_str),
        Some("timed-out")
    );
    assert_eq!(
        after_timeout.get("failuresInARow").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        after_timeout.get("skipsInARow").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        after_timeout.get("durationMs").map(String::as_str),
        Some("600000")
    );

    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    let cleared = hash(&client, &key).await?;
    assert_eq!(cleared.get("failuresInARow").map(String::as_str), Some("0"));
    assert_eq!(
        cleared.get("succeededAt").map(String::as_str),
        Some(FINISHED)
    );
    let since: Option<String> = client.get(recorder.records_since_key()).await?;
    assert_eq!(since.as_deref(), Some(FINISHED));
    forget(&client, vec![key, recorder.records_since_key()]).await
}

/// A success keeps what its job said it did, so a job that never finds
/// anything to do can be told from one that works; a later success that
/// said nothing takes it away, and a failure leaves the last success's.
#[tokio::test]
async fn a_success_keeps_what_its_job_said_it_did() -> TestResult {
    let (client, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Incident:DeleteResolvedIncidents";
    let key = recorder.record_key(job);
    let mut did = run(job, ScheduledJobOutcome::Success, None)?;
    did.done = Some(JobExecutionResult {
        records_processed: 3,
        summary: "deleted 3 incidents\nsecond line".to_string(),
    });
    recorder.write(&did).await?;
    let kept = hash(&client, &key).await?;
    assert_eq!(kept.get("recordsProcessed").map(String::as_str), Some("3"));
    assert_eq!(
        kept.get("summary").map(String::as_str),
        Some("deleted 3 incidents")
    );

    recorder
        .write(&run(job, ScheduledJobOutcome::Failed, Some("refused"))?)
        .await?;
    let after_failure = hash(&client, &key).await?;
    assert_eq!(
        after_failure.get("recordsProcessed").map(String::as_str),
        Some("3")
    );

    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    let said_nothing = hash(&client, &key).await?;
    assert!(!said_nothing.contains_key("recordsProcessed"));
    assert!(!said_nothing.contains_key("summary"));
    assert_eq!(
        describe_run_summary(&"y".repeat(400)),
        format!("{}...", "y".repeat(300))
    );
    forget(&client, vec![key, recorder.records_since_key()]).await
}

/// A run's end is written in the background, and one Valkey refuses is let
/// go without failing anything.
#[tokio::test]
async fn a_run_is_recorded_in_the_background_and_a_refusal_let_go() -> TestResult {
    let (client, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Telemetry:Compact";
    let key = recorder.record_key(job);
    recorder.record(run(job, ScheduledJobOutcome::Success, None)?);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while hash(&client, &key).await?.is_empty() {
        if tokio::time::Instant::now() > deadline {
            return Err("the record was not written".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let held = recorder.record_key("Held:AsText");
    let _: () = client.set(&held, "not a hash", None, None, false).await?;
    let refused = run("Held:AsText", ScheduledJobOutcome::Success, None)?;
    assert!(recorder.write(&refused).await.is_err());
    recorder.record(refused);
    tokio::time::sleep(Duration::from_millis(200)).await;
    forget(&client, vec![key, held, recorder.records_since_key()]).await
}

/// With no runtime to write on, a record is let go.
#[test]
fn a_record_with_no_runtime_is_let_go() -> TestResult {
    ou_testkit::trace_everything();
    let client = Builder::from_config(Config::default()).build()?;
    ValkeyRunRecorder::new(client).record(run("Any", ScheduledJobOutcome::Success, None)?);
    Ok(())
}

/// Node's outcome words.
#[test]
fn outcomes_are_named_as_node_names_them() {
    assert_eq!(outcome_word(ScheduledJobOutcome::Success), "success");
    assert_eq!(outcome_word(ScheduledJobOutcome::Failed), "failed");
    assert_eq!(outcome_word(ScheduledJobOutcome::TimedOut), "timed-out");
    assert_eq!(outcome_word(ScheduledJobOutcome::Skipped), "skipped");
}

/// A run's error is its first line, secrets taken out, cut short.
#[test]
fn a_runs_error_is_its_first_line_without_secrets() {
    assert_eq!(
        describe_run_error(Some("\n\n  first line  \nsecond")),
        "first line"
    );
    assert_eq!(describe_run_error(Some("plain words")), "plain words");
    assert_eq!(describe_run_error(Some("")), "An error with no message");
    assert_eq!(describe_run_error(None), "An error with no message");
    assert_eq!(
        describe_run_error(Some(&"x".repeat(500))),
        format!("{}...", "x".repeat(300))
    );
    let login = concat!(
        "could not log in to postgres://oneuptime:",
        "hunter2",
        "@db:5432/x"
    );
    assert_eq!(
        describe_run_error(Some(login)),
        "could not log in to postgres://oneuptime:[REDACTED]@db:5432/x"
    );
}

/// Node's full log-redaction rules via `ou-log-redaction` (#14096), including
/// multi-line PEM private key blocks, escaped JSON secrets, and `"code"` members.
#[test]
fn secrets_are_taken_out_as_node_takes_them_out() {
    let cases: [(String, &str); 19] = [
        (
            concat!("rejected Bearer ", "abc.def-123456").to_string(),
            "rejected Bearer [REDACTED]",
        ),
        (
            "Bearer authentication failed".to_string(),
            "Bearer authentication failed",
        ),
        (
            concat!(r#"{"client_secret":"#, r#""abc"}"#).to_string(),
            r#"{"client_secret":"[REDACTED]"}"#,
        ),
        (
            concat!(r#"{"password":"#, "123456}").to_string(),
            r#"{"password":"[REDACTED]"}"#,
        ),
        (
            concat!("pass", "word=", "hunter2 next").to_string(),
            "password=[REDACTED] next",
        ),
        (
            concat!("Authorization: Bearer ", "abc123").to_string(),
            "Authorization: [REDACTED]",
        ),
        (
            concat!("callback?code=", "4/0AX4XfWh&state=1").to_string(),
            "callback?code=[REDACTED]&state=1",
        ),
        (
            concat!(
                "token ",
                "eyJ",
                "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dozjgNryP4J3jVmNHl0w5N"
            )
            .to_string(),
            "token [REDACTED]",
        ),
        (
            concat!("slack ", "xox", "b-123456789012-abcdefgh").to_string(),
            "slack [REDACTED]",
        ),
        (
            concat!("app ", "xapp", "-1-A0123-4567890").to_string(),
            "app [REDACTED]",
        ),
        (
            format!("github {}{}", concat!("gh", "p_"), "a".repeat(36)),
            "github [REDACTED]",
        ),
        (
            concat!("aws ", "AKIA", "IOSFODNN7EXAMPLE").to_string(),
            "aws [REDACTED]",
        ),
        (
            format!("google {}{}", concat!("AI", "za"), "b".repeat(35)),
            "google [REDACTED]",
        ),
        (
            format!(
                "agent ouca_0f8fad5b-d9cb-469f-a165-70867728950e_{}",
                "c".repeat(64)
            ),
            "agent ouca_0f8fad5b-d9cb-469f-a165-70867728950e_[REDACTED]",
        ),
        (
            format!(
                "https://api.telegram.org/bot123456:{}/sendMessage",
                "d".repeat(30)
            ),
            "https://api.telegram.org/bot[REDACTED]/sendMessage",
        ),
        (
            concat!("redis://default:", "s3cret", "@cache:6379").to_string(),
            "redis://default:[REDACTED]@cache:6379",
        ),
        (
            concat!(
                "-----BEGIN RSA PRIVATE KEY-----\n",
                "MIIEowIBAAKCAQEAsecretkeymaterial\n",
                "-----END RSA PRIVATE KEY-----\n",
                "tls handshake failed"
            )
            .to_string(),
            "[REDACTED]",
        ),
        (
            r#"wrapped {\"api_key\":\"super-secret-value\"}"#.to_string(),
            r#"wrapped {\"api_key\":\"[REDACTED]\"}"#,
        ),
        (
            r#"oauth {"code":"auth-code-999","state":"ok"}"#.to_string(),
            r#"oauth {"code":"[REDACTED]","state":"ok"}"#,
        ),
    ];
    for (text, redacted) in cases {
        assert_eq!(describe_run_error(Some(&text)), redacted, "{text}");
    }
    assert_eq!(
        describe_run_error_with_limit(Some("token=abc1234567890"), 12, "empty"),
        "token=[REDAC..."
    );
    assert_eq!(describe_run_error_with_limit(None, 50, "empty"), "empty");
}

/// What OneUptime Health reads of the scheduled jobs: every job the worker
/// registers, by the record its runs left - one that keeps failing, one with
/// no record yet - and the findings and the page made from them.
#[tokio::test]
async fn oneuptime_health_reads_the_jobs_the_worker_registers_by_their_records() -> TestResult {
    let Some((client, _)) = recorder().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let prefix = format!("ou-workers-test:{}:", uuid::Uuid::new_v4());
    let recorder = ValkeyRunRecorder::new(client.clone()).with_key_prefix(prefix.clone());
    let dictionary = Arc::new(JobDictionary::new());
    let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:Job", |_ctx| async { Ok(()) });
    for (name, schedule) in [("Test:Failing", "* * * * *"), ("Test:New", "0 3 * * *")] {
        let _ = dictionary.register_cron(
            name,
            CronOptions::new(schedule),
            Arc::clone(&handler),
            false,
            &read_worker_queues(None, Some("worker")),
            false,
        );
    }
    let source = RegisteredJobRecords::new(
        Arc::clone(&dictionary),
        Arc::new(ValkeyCacheBackend::connect(&url).await?),
    )
    .with_key_prefix(prefix);

    // Three runs that failed, the last a minute ago.
    let now = Utc::now();
    for minutes_ago in [3, 2, 1] {
        let started_at = now - chrono::Duration::minutes(minutes_ago);
        recorder
            .write(&ScheduledJobRunRecord {
                started_at,
                finished_at: started_at + chrono::Duration::seconds(1),
                ..run(
                    "Test:Failing",
                    ScheduledJobOutcome::Failed,
                    Some("the database refused"),
                )?
            })
            .await?;
    }
    let read = source.read(now).await;
    let jobs = read.as_ref().map_err(|unread| format!("{unread:?}"))?;
    assert_eq!(jobs.jobs.len(), 2);
    assert_eq!(jobs.jobs[0].name, "Test:Failing");
    assert_eq!(jobs.jobs[0].interval, Some(chrono::Duration::minutes(1)));
    let record = jobs.jobs[0].record.as_ref().ok_or("its record")?;
    assert_eq!(record.failures_in_a_row, 3);
    assert_eq!(record.outcome.as_deref(), Some("failed"));
    assert_eq!(jobs.jobs[1].record, None);
    assert!(jobs.records_since <= now);

    let findings = scheduled_job_findings(jobs, &[], now, InstallKind::DockerCompose);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        findings[0].sentence,
        "The scheduled job Test:Failing failed its last 3 runs. The last error: the database refused"
    );
    let answer = scheduled_jobs_answer(&read, now);
    assert_eq!(answer["isChecked"], true);
    assert_eq!(answer["jobs"][0]["state"], "failing");
    assert_eq!(answer["jobs"][1]["state"], "no-run-yet");

    // A server that registers none does not run the jobs' code.
    let none = RegisteredJobRecords::new(
        Arc::new(JobDictionary::new()),
        Arc::new(ValkeyCacheBackend::connect(&url).await?),
    );
    assert_eq!(none.read(now).await, Err(ScheduledJobsUnread::NoJobsHere));
    forget(
        &client,
        vec![
            recorder.record_key("Test:Failing"),
            recorder.records_since_key(),
        ],
    )
    .await
}

/// In single-node zero-Valkey mode, `PgRunRecorder` + `PgRegisteredJobRecords`
/// persist scheduled job run history in PostgreSQL (`ou_scheduled_job_runs`) so
/// it survives restarts and remains readable by OneUptime Health (#14410 F8).
#[tokio::test]
async fn pg_run_recorder_persists_run_history_for_single_node_health_across_restarts() -> TestResult
{
    let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
    let pool = db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let prefix = format!("pg-hist-{}:", uuid::Uuid::new_v4());
    let dictionary = Arc::new(JobDictionary::new());
    let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:Job", |_ctx| async { Ok(()) });
    for (name, schedule) in [
        ("Test:Healthy", "* * * * *"),
        ("Test:Failing", "* * * * *"),
        ("Test:New", "0 3 * * *"),
    ] {
        let _ = dictionary.register_cron(
            name,
            CronOptions::new(schedule),
            Arc::clone(&handler),
            false,
            &read_worker_queues(None, Some("worker")),
            false,
        );
    }

    let now = Utc::now();
    // Recorder instance 1 writes runs (success -> skipped -> failure streak).
    let recorder = PgRunRecorder::new(pool.clone()).with_key_prefix(prefix.clone());
    recorder
        .write(&ScheduledJobRunRecord {
            started_at: now - chrono::Duration::minutes(2),
            finished_at: now - chrono::Duration::minutes(2) + chrono::Duration::milliseconds(420),
            done: Some(JobExecutionResult {
                records_processed: 7,
                summary: "processed 7 rows".to_string(),
            }),
            ..run("Test:Healthy", ScheduledJobOutcome::Success, None)?
        })
        .await?;
    recorder
        .write(&ScheduledJobRunRecord {
            started_at: now - chrono::Duration::minutes(1),
            finished_at: now - chrono::Duration::minutes(1),
            ..run("Test:Healthy", ScheduledJobOutcome::Skipped, None)?
        })
        .await?;
    for minutes_ago in [3, 2, 1] {
        let started_at = now - chrono::Duration::minutes(minutes_ago);
        recorder
            .write(&ScheduledJobRunRecord {
                started_at,
                finished_at: started_at + chrono::Duration::seconds(1),
                ..run(
                    "Test:Failing",
                    ScheduledJobOutcome::Failed,
                    Some("the database refused"),
                )?
            })
            .await?;
    }
    drop(recorder);

    // Fresh reader instance ("after restart") sees all persisted history.
    let source =
        PgRegisteredJobRecords::new(Arc::clone(&dictionary), pool.clone()).with_key_prefix(prefix);
    let read = source.read(now).await;
    let jobs = read.as_ref().map_err(|unread| format!("{unread:?}"))?;
    assert_eq!(jobs.jobs.len(), 3);

    let healthy = jobs
        .jobs
        .iter()
        .find(|j| j.name == "Test:Healthy")
        .and_then(|j| j.record.as_ref())
        .ok_or("healthy record")?;
    assert_eq!(healthy.outcome.as_deref(), Some("skipped"));
    assert_eq!(healthy.skips_in_a_row, 1);
    assert_eq!(healthy.failures_in_a_row, 0);
    assert_eq!(healthy.duration_ms, Some(420));
    assert!(healthy.succeeded_at.is_some());

    let failing = jobs
        .jobs
        .iter()
        .find(|j| j.name == "Test:Failing")
        .and_then(|j| j.record.as_ref())
        .ok_or("failing record")?;
    assert_eq!(failing.outcome.as_deref(), Some("failed"));
    assert_eq!(failing.failures_in_a_row, 3);
    assert_eq!(failing.error.as_deref(), Some("the database refused"));

    let new_job = jobs
        .jobs
        .iter()
        .find(|j| j.name == "Test:New")
        .ok_or("new job")?;
    assert_eq!(new_job.record, None);

    let findings = scheduled_job_findings(jobs, &[], now, InstallKind::DockerCompose);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        findings[0].sentence,
        "The scheduled job Test:Failing failed its last 3 runs. The last error: the database refused"
    );
    let answer = scheduled_jobs_answer(&read, now);
    assert_eq!(answer["isChecked"], true);

    let empty = PgRegisteredJobRecords::new(Arc::new(JobDictionary::new()), pool);
    assert_eq!(empty.read(now).await, Err(ScheduledJobsUnread::NoJobsHere));
    Ok(())
}
