//! Each scheduled job's runs, kept in PostgreSQL for OneUptime Health: what a run leaves of
//! itself, counted as Node's `ScheduledJobRuns.ts` counts it.

use chrono::{DateTime, Utc};
use ou_admin::scheduled_jobs::{
    scheduled_job_findings, scheduled_jobs_answer, ScheduledJobsSource, ScheduledJobsUnread,
};
use ou_config::setup::InstallKind;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::{CronOptions, FnJobHandler, JobDictionary, WorkerJobHandler};
use ou_workers::execution::{ScheduledJobOutcome, ScheduledJobRunRecord, ScheduledJobRunRecorder};
use ou_workers::queues::read_worker_queues;
use ou_workers::run_history::{
    describe_run_error, describe_run_error_with_limit, describe_run_summary, outcome_word,
};
use ou_workers::scheduled_job_records::PgRegisteredJobRecords;
use ou_workers::PgRunRecorder;
use serde_json::{json, Value};
use sqlx::PgPool;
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

/// A database with the jobs' tables, and a recorder writing to it; `None` to skip.
async fn recorder() -> Fallible<Option<(TestPgDatabase, PgPool, PgRunRecorder)>> {
    ou_testkit::trace_everything();
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(None);
    };
    let pool = db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let recorder = PgRunRecorder::new(pool.clone());
    Ok(Some((db, pool, recorder)))
}

/// What is recorded of `job`, times in UTC to the millisecond, without what is not.
async fn recorded(pool: &PgPool, job: &str) -> Fallible<Option<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_object_agg("key", CASE
                   WHEN "key" LIKE '%\_at' THEN to_jsonb(to_char(
                       ("value" #>> '{}')::timestamptz AT TIME ZONE 'UTC',
                       'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
                   ELSE "value" END)
           FROM "ou_scheduled_job_runs" AS "run", jsonb_each(to_jsonb("run"))
           WHERE "job_name" = $1 AND "value" <> 'null' AND "key" NOT IN ('job_name', 'updated_at')
           GROUP BY "job_name""#,
    )
    .bind(job)
    .fetch_optional(pool)
    .await?)
}

/// A run that succeeded says when, how long it took, and clears the failures in a row.
#[tokio::test]
async fn a_success_is_recorded_as_node_records_it() -> TestResult {
    let (_db, pool, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "DataRetention:DeleteOldLogs";
    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    assert_eq!(
        recorded(&pool, job).await?,
        Some(json!({
            "attempted_at": STARTED,
            "outcome": "success",
            "started_at": STARTED,
            "finished_at": FINISHED,
            "duration_ms": 2_500,
            "succeeded_at": FINISHED,
            "failures_in_a_row": 0,
            "skips_in_a_row": 0,
        }))
    );
    Ok(())
}

/// Failures count up with the first line of their error, a skip counts its own and keeps the last
/// run's times, and a success clears both counts.
#[tokio::test]
async fn failures_and_skips_count_up_and_a_success_clears_them() -> TestResult {
    let (_db, pool, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Certificates:Renew";
    let refused = "connect ECONNREFUSED 10.0.0.4:5432\n    at TCP.onconnect";
    for _ in 0..2 {
        recorder
            .write(&run(job, ScheduledJobOutcome::Failed, Some(refused))?)
            .await?;
    }
    let mut expected = json!({
        "attempted_at": STARTED,
        "outcome": "failed",
        "started_at": STARTED,
        "finished_at": FINISHED,
        "duration_ms": 2_500,
        "failed_at": FINISHED,
        "error": "connect ECONNREFUSED 10.0.0.4:5432",
        "failures_in_a_row": 2,
        "skips_in_a_row": 0,
    });
    assert_eq!(recorded(&pool, job).await?.as_ref(), Some(&expected));

    let mut skipped = run(job, ScheduledJobOutcome::Skipped, None)?;
    skipped.started_at = at("2026-12-04T12:01:00.000Z")?;
    skipped.finished_at = skipped.started_at;
    recorder.write(&skipped).await?;
    expected["attempted_at"] = json!("2026-12-04T12:01:00.000Z");
    expected["outcome"] = json!("skipped");
    expected["skips_in_a_row"] = json!(1);
    assert_eq!(recorded(&pool, job).await?.as_ref(), Some(&expected));

    let mut timed_out = run(
        job,
        ScheduledJobOutcome::TimedOut,
        Some("ran past its time"),
    )?;
    timed_out.finished_at = at("2026-12-04T12:10:00.000Z")?;
    recorder.write(&timed_out).await?;
    let timed_out = json!({
        "attempted_at": STARTED,
        "outcome": "timed-out",
        "started_at": STARTED,
        "finished_at": "2026-12-04T12:10:00.000Z",
        "duration_ms": 600_000,
        "failed_at": "2026-12-04T12:10:00.000Z",
        "error": "ran past its time",
        "failures_in_a_row": 3,
        "skips_in_a_row": 0,
    });
    assert_eq!(recorded(&pool, job).await?.as_ref(), Some(&timed_out));

    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    let cleared = recorded(&pool, job).await?.ok_or("its record")?;
    assert_eq!(cleared["failures_in_a_row"], 0);
    assert_eq!(cleared["succeeded_at"], FINISHED);
    Ok(())
}

/// A success keeps what its job said it did, so a job that never finds anything to do can be told
/// from one that works; a later success that said nothing takes it away, and a failure leaves the
/// last success's.
#[tokio::test]
async fn a_success_keeps_what_its_job_said_it_did() -> TestResult {
    let (_db, pool, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Incident:DeleteResolvedIncidents";
    let mut did = run(job, ScheduledJobOutcome::Success, None)?;
    did.done = Some(JobExecutionResult {
        records_processed: 3,
        summary: "deleted 3 incidents\nsecond line".to_string(),
    });
    recorder.write(&did).await?;
    recorder
        .write(&run(job, ScheduledJobOutcome::Failed, Some("refused"))?)
        .await?;
    let kept = recorded(&pool, job).await?.ok_or("its record")?;
    assert_eq!(kept["records_processed"], 3);
    assert_eq!(kept["summary"], "deleted 3 incidents");

    recorder
        .write(&run(job, ScheduledJobOutcome::Success, None)?)
        .await?;
    let said_nothing = recorded(&pool, job).await?.ok_or("its record")?;
    assert_eq!(said_nothing.get("records_processed"), None);
    assert_eq!(said_nothing.get("summary"), None);
    assert_eq!(
        describe_run_summary(&"y".repeat(400)),
        format!("{}...", "y".repeat(300))
    );
    Ok(())
}

/// A run's end is written in the background, and one PostgreSQL refuses is let go without failing
/// anything.
#[tokio::test]
async fn a_run_is_recorded_in_the_background_and_a_refusal_let_go() -> TestResult {
    let (_db, pool, recorder) = ou_testkit::or_skip!(recorder().await?);
    let job = "Telemetry:Compact";
    recorder.record(run(job, ScheduledJobOutcome::Success, None)?);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while recorded(&pool, job).await?.is_none() {
        if tokio::time::Instant::now() > deadline {
            return Err("the record was not written".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    pool.close().await;
    let refused = run(job, ScheduledJobOutcome::Success, None)?;
    assert!(recorder.write(&refused).await.is_err());
    recorder.record(refused);
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// With no runtime to write on, a record is let go.
#[test]
fn a_record_with_no_runtime_is_let_go() -> TestResult {
    ou_testkit::trace_everything();
    let runtime = tokio::runtime::Runtime::new()?;
    let pool = runtime.block_on(async { PgPool::connect_lazy("postgres://127.0.0.1:1/none") })?;
    PgRunRecorder::new(pool).record(run("Any", ScheduledJobOutcome::Success, None)?);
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

/// What OneUptime Health reads of the scheduled jobs, also after a restart (#14410 F8): every job
/// the worker registers, by the record its runs left - one that works, one that keeps failing, one
/// with no record yet - and the findings and the page made from them.
#[tokio::test]
async fn oneuptime_health_reads_the_jobs_the_worker_registers_by_their_records() -> TestResult {
    let (_db, pool, recorder) = ou_testkit::or_skip!(recorder().await?);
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

    // The server that starts next reads it all.
    let source = PgRegisteredJobRecords::new(Arc::clone(&dictionary), pool.clone());
    let read = source.read(now).await;
    let jobs = read.as_ref().map_err(|unread| format!("{unread:?}"))?;
    assert_eq!(jobs.jobs.len(), 3);
    assert!(jobs.records_since <= now);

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
    assert_eq!(new_job.interval, Some(chrono::Duration::days(1)));

    let findings = scheduled_job_findings(jobs, &[], now, InstallKind::DockerCompose);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        findings[0].sentence,
        "The scheduled job Test:Failing failed its last 3 runs. The last error: the database refused"
    );
    let answer = scheduled_jobs_answer(&read, now);
    assert_eq!(answer["isChecked"], true);
    let state = |name: &str| {
        let jobs = answer["jobs"].as_array()?;
        let job = jobs.iter().find(|job| job["name"] == name)?;
        job["state"].as_str()
    };
    assert_eq!(state("Test:Failing"), Some("failing"));
    assert_eq!(state("Test:New"), Some("no-run-yet"));

    // A record counts for five weeks after the job's last run.
    let later = source.read(now + chrono::Duration::days(36)).await;
    let later = later.map_err(|unread| format!("{unread:?}"))?;
    assert!(later.jobs.iter().all(|job| job.record.is_none()));

    // A server that registers none does not run the jobs' code.
    let empty = PgRegisteredJobRecords::new(Arc::new(JobDictionary::new()), pool);
    assert_eq!(empty.read(now).await, Err(ScheduledJobsUnread::NoJobsHere));
    Ok(())
}
