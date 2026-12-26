//! What OneUptime is told of a job, for each way it can go.

use super::*;
use crate::ai_agent::claims::RecentJobs;
use crate::ai_agent::in_memory::Seen;

const RENEWAL: &str = "/job/job-1/heartbeat";
const REPORT: &str = "/job/job-1/result";

fn job() -> Value {
    json!({ "jobId": "job-1", "origin": "AiInvestigation" })
}

/// The report of a command that never started, for this reason.
fn never_started(reason: &str) -> Value {
    json!({
        "agentId": "agent-1",
        "agentKey": "key-1",
        "success": false,
        "output": "",
        "errorMessage": reason,
    })
}

/// The report of [`it_ran`].
fn ran() -> Value {
    json!({
        "agentId": "agent-1",
        "agentKey": "key-1",
        "success": true,
        "output": "[stdout]\nweb-1\n",
        "exitCode": 0,
    })
}

fn no_answer(after: Duration) -> (Duration, IngestResponse) {
    let cut = "Could not reach OneUptime: connection closed".to_string();
    (after, IngestResponse::unanswered(cut))
}

/// Lets an agent do the job for `time`: what its commands saw of a wish to stop them.
async fn does_the_job(
    one_uptime: &Arc<InMemory>,
    job_takes: Duration,
    outcome: Result<JobReport, String>,
    time: Duration,
) -> Result<Vec<Option<String>>, Box<dyn Error>> {
    let ingest = Arc::clone(one_uptime) as Arc<dyn Ingest>;
    let agent = start_with(ingest, usual_pace(), job_takes, outcome);
    let stopped_for = Arc::clone(&agent.kind.stopped_for);
    sleep(time).await;
    agent.stop().await?;
    let stopped_for = stopped_for.lock().clone();
    Ok(stopped_for)
}

#[tokio::test(start_paused = true)]
async fn a_command_that_did_not_start_is_reported_without_output_or_exit_code() -> TestResult {
    let refusal = "Refused by the Host AI agent: this command stops the init system.";
    let not_run = "The AI agent did not run this command: when it was about to start, OneUptime";
    let lost =
        "answered that the job is no longer this agent's (its lease lapsed, or it already ended).";
    let stop = json!({ "status": "ok", "stop": true, "reason": " AI is off for this host. " });
    let gone = json!({ "message": "Job not found." });
    let rows = [
        // The agent's own refusal: OneUptime is asked nothing.
        (
            Err(refusal.to_string()),
            200,
            json!({}),
            refusal.to_string(),
        ),
        (
            Ok(it_ran()),
            200,
            stop,
            format!("{not_run} said to stop: AI is off for this host."),
        ),
        (
            Ok(it_ran()),
            200,
            json!({ "stop": true }),
            format!("{not_run} said to stop: OneUptime said to stop this command."),
        ),
        (Ok(it_ran()), 404, gone.clone(), format!("{not_run} {lost}")),
        (Ok(it_ran()), 401, gone, format!("{not_run} {lost}")),
    ];
    for (outcome, status, answer, reason) in rows {
        let is_refused = outcome.is_err();
        let one_uptime = InMemory::with_job(job(), move |seen| match seen.path.as_str() {
            RENEWAL => (Duration::from_millis(5), answered(status, &answer)),
            _ => usual(seen),
        });
        let started = does_the_job(&one_uptime, secs(1), outcome, secs(5)).await?;
        assert!(started.is_empty(), "{reason}");
        let reports = one_uptime.to(REPORT);
        let reports: Vec<&Value> = reports.iter().map(|seen| &seen.body).collect();
        assert_eq!(reports, [&never_started(&reason)]);
        assert_eq!(one_uptime.to(RENEWAL).is_empty(), is_refused, "{reason}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_command_runs_when_oneuptime_does_not_answer_right_before_it() -> TestResult {
    let one_uptime = InMemory::with_job(job(), |seen| match seen.path.as_str() {
        RENEWAL => no_answer(secs(3600)),
        _ => usual(seen),
    });
    let started = does_the_job(&one_uptime, secs(1), Ok(it_ran()), secs(10)).await?;
    assert_eq!(started, [None]);
    let reports = one_uptime.to(REPORT);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].body, ran());
    // Five seconds for the answer, and one for the command.
    assert!(is_about(reports[0].at, secs(6)), "{:?}", reports[0].at);
    Ok(())
}

/// Enable AI is turned off while the command runs.
#[tokio::test(start_paused = true)]
async fn a_command_that_has_started_runs_to_its_end_and_is_reported() -> TestResult {
    let log = LogCapture::start()?;
    let one_uptime = InMemory::with_job(job(), |seen| match seen.path.as_str() {
        RENEWAL if seen.at > secs(1) => (
            Duration::from_millis(5),
            answered(200, &json!({ "stop": true, "reason": "AI is off." })),
        ),
        _ => usual(seen),
    });
    let started = does_the_job(&one_uptime, secs(35), Ok(it_ran()), secs(50)).await?;
    // The command could have asked, as a cloud's change does right before its call.
    assert_eq!(started, [Some("AI is off.".to_string())]);
    let reports = one_uptime.to(REPORT);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].body, ran());
    // Right before it started, and every ten seconds while it ran.
    let renewals = one_uptime.times(RENEWAL);
    assert_eq!(renewals.len(), 4, "{renewals:?}");
    let signed = json!({ "agentId": "agent-1", "agentKey": "key-1" });
    assert!(one_uptime
        .to(RENEWAL)
        .iter()
        .all(|seen| seen.body == signed));
    assert!(gaps(&renewals)
        .into_iter()
        .all(|gap| is_about(gap, secs(10))));
    let said = "it is left to finish, and its result is reported.";
    assert_eq!(count(&log.text()?, "WARN", said), 1);
    Ok(())
}

/// The gaps between the times a report was sent, when OneUptime does not take it `times` times.
async fn sent_again(
    times: usize,
    asks_for: Option<Duration>,
) -> Result<(Vec<Duration>, Arc<InMemory>), Box<dyn Error>> {
    let left = Mutex::new(times);
    let one_uptime = InMemory::with_job(job(), move |seen: &Seen| {
        if seen.path != REPORT {
            return usual(seen);
        }
        let mut left = left.lock();
        if *left == 0 {
            return usual(seen);
        }
        *left -= 1;
        let mut answer = answered(503, &json!({}));
        answer.retry_after = asks_for;
        (Duration::from_millis(5), answer)
    });
    does_the_job(&one_uptime, secs(1), Ok(it_ran()), 10 * MINUTE).await?;
    Ok((gaps(&one_uptime.times(REPORT)), one_uptime))
}

#[tokio::test(start_paused = true)]
async fn a_report_oneuptime_did_not_take_is_sent_again() -> TestResult {
    let half = Duration::from_millis(500);
    let waits = [half, secs(1), secs(2), secs(4), secs(8)];
    let are = |gaps: &[Duration], expected: &[Duration]| {
        let mut pairs = gaps.iter().zip(expected);
        gaps.len() == expected.len() && pairs.all(|(gap, wait)| is_about(*gap, *wait))
    };
    let (gaps, one_uptime) = sent_again(5, None).await?;
    assert!(are(&gaps, &waits), "{gaps:?}");
    let reports = one_uptime.to(REPORT);
    assert!(reports.iter().all(|seen| seen.body == ran()));
    // The job stays the agent's meanwhile, for which OneUptime has to hear of it.
    assert!(one_uptime.to(RENEWAL).len() >= 2);

    // Six times at most.
    let log = LogCapture::start()?;
    let (gaps, _) = sent_again(usize::MAX, None).await?;
    assert!(are(&gaps, &waits), "{gaps:?}");
    let gave_up = "Could not deliver this job's result after 6 attempts";
    assert_eq!(count(&log.text()?, "ERROR", gave_up), 1);

    // As late as OneUptime asks for, and the job is kept for as long.
    let (gaps, one_uptime) = sent_again(1, Some(secs(60))).await?;
    assert!(are(&gaps, &[secs(60)]), "{gaps:?}");
    assert!(one_uptime.to(RENEWAL).len() >= 6);
    Ok(())
}

/// OneUptime said while the command ran that the job is another's, or was not there for longer
/// than it takes a job for the agent's.
#[tokio::test(start_paused = true)]
async fn a_report_is_not_sent_again_once_the_job_is_no_longer_the_agents() -> TestResult {
    for is_said in [true, false] {
        let log = LogCapture::start()?;
        let one_uptime = InMemory::with_job(job(), move |seen| match seen.path.as_str() {
            RENEWAL if seen.at > secs(1) && is_said => (
                Duration::from_millis(5),
                answered(404, &json!({ "message": "Job not found." })),
            ),
            RENEWAL if seen.at > secs(1) => no_answer(Duration::ZERO),
            REPORT => no_answer(Duration::ZERO),
            _ => usual(seen),
        });
        does_the_job(&one_uptime, secs(45), Ok(it_ran()), 5 * MINUTE).await?;
        assert_eq!(one_uptime.to(REPORT).len(), 1, "{is_said}");
        let gave_up = "Could not deliver this job's result, and the job is no longer this agent's";
        assert_eq!(count(&log.text()?, "ERROR", gave_up), 1, "{is_said}");
        // No reason to ask on once OneUptime has said it.
        let renewals = one_uptime.to(RENEWAL).len();
        assert_eq!(renewals, if is_said { 2 } else { 5 });
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_report_oneuptime_answers_for_good_is_sent_once() -> TestResult {
    for (status, answer, said) in [
        (
            200,
            json!({ "accepted": true }),
            "Delivered a command result",
        ),
        (
            200,
            json!({ "accepted": false }),
            "OneUptime did not store this job's result: the job is no longer this agent's",
        ),
        (
            400,
            json!({ "message": "No such job." }),
            "OneUptime refused this job's result",
        ),
    ] {
        let log = LogCapture::start()?;
        let one_uptime = InMemory::with_job(job(), move |seen| match seen.path.as_str() {
            REPORT => (Duration::from_millis(5), answered(status, &answer)),
            _ => usual(seen),
        });
        does_the_job(&one_uptime, secs(1), Ok(it_ran()), 5 * MINUTE).await?;
        assert_eq!(one_uptime.to(REPORT).len(), 1, "{said}");
        assert_eq!(count(&log.text()?, "", said), 1, "{said}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_large_report_is_sent_compressed_and_as_it_is_where_that_cannot_be_read() -> TestResult {
    for reads_compressed in [true, false] {
        let one_uptime = InMemory::with_job(job(), move |seen| {
            if seen.path == REPORT && seen.is_compressed && !reads_compressed {
                let refused = answered(400, &json!({ "message": "Not JSON." }));
                return (Duration::from_millis(5), refused);
            }
            usual(seen)
        });
        let printed = JobReport {
            output: "x".repeat(2000),
            ..it_ran()
        };
        does_the_job(&one_uptime, secs(1), Ok(printed), secs(30)).await?;
        let sent: Vec<bool> = one_uptime
            .to(REPORT)
            .iter()
            .map(|seen| seen.is_compressed)
            .collect();
        let expected: &[bool] = if reads_compressed {
            &[true]
        } else {
            &[true, false]
        };
        assert_eq!(sent, expected);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_job_that_is_handed_out_twice_runs_once() -> TestResult {
    let one_uptime = InMemory::new(|seen| {
        if seen.path == "/claim-next-job" && seen.at < secs(5) {
            return (
                Duration::from_millis(5),
                answered(200, &json!({ "job": job() })),
            );
        }
        usual(seen)
    });
    let log = LogCapture::start()?;
    let started = does_the_job(&one_uptime, secs(1), Ok(it_ran()), secs(20)).await?;
    assert_eq!(started.len(), 1);
    assert_eq!(one_uptime.to(REPORT).len(), 1);
    assert_eq!(count(&log.text()?, "WARN", "no command runs twice"), 1);
    Ok(())
}

/// OneUptime answers a request that does not wait with a job, after the agent was told to stop.
#[tokio::test(start_paused = true)]
async fn a_job_that_arrives_while_the_agent_stops_is_reported_as_not_run() -> TestResult {
    let one_uptime = InMemory::new(|seen| {
        if seen.path == "/claim-next-job" {
            return (secs(2), answered(200, &json!({ "job": job() })));
        }
        usual(seen)
    });
    let pace = AgentPace {
        claim_wait_seconds: 0,
        ..usual_pace()
    };
    let ingest = Arc::clone(&one_uptime) as Arc<dyn Ingest>;
    let agent = start_with(ingest, pace, secs(1), Ok(it_ran()));
    let stopped_for = Arc::clone(&agent.kind.stopped_for);
    sleep(secs(1)).await;
    agent.stop().await?;
    assert!(stopped_for.lock().is_empty());
    let mut seen = one_uptime.seen();
    assert_eq!(
        seen.pop().map(|seen| seen.path).as_deref(),
        Some("/disconnect")
    );
    let reason = "The AI agent did not run this command: it was shutting down.";
    let report = seen.pop().ok_or("nothing was reported")?;
    assert_eq!(
        (report.path.as_str(), &report.body),
        (REPORT, &never_started(reason))
    );
    Ok(())
}

#[test]
fn remembered_jobs_are_forgotten_together_once_there_are_too_many() {
    let mut recent = RecentJobs::new(2);
    assert!(recent.first_seen("a"));
    assert!(!recent.first_seen("a"));
    assert!(recent.first_seen("b"));
    // A third is one too many, so it starts over.
    assert!(recent.first_seen("c"));
    assert!(recent.first_seen("a"));
}
