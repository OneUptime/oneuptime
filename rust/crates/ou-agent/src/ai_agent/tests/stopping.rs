//! What an agent still does once it is told to stop, and how long that takes.

use super::*;

/// The job every one of these tests hands out.
fn job() -> Value {
    json!({ "jobId": "job-1", "origin": "AiInvestigation" })
}

/// Starts an agent on that job, whose command takes `job_takes`, and tells it to stop after
/// `after`: how long it takes to stop.
async fn stopped_after(
    one_uptime: &Arc<InMemory>,
    job_takes: Duration,
    after: Duration,
) -> Result<Duration, Box<dyn Error>> {
    let ingest = Arc::clone(one_uptime) as Arc<dyn Ingest>;
    let agent = start(ingest, usual_pace(), job_takes);
    sleep(after).await;
    let told = Instant::now();
    agent.stop().await?;
    Ok(told.elapsed())
}

fn paths(one_uptime: &InMemory) -> Vec<String> {
    one_uptime
        .seen()
        .into_iter()
        .map(|seen| seen.path)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_command_that_ends_in_time_is_reported_before_the_sign_off() -> TestResult {
    let one_uptime = InMemory::with_job(job(), usual);
    let took = stopped_after(&one_uptime, secs(5), secs(1)).await?;
    assert!(took < secs(5), "{took:?}");
    let paths = paths(&one_uptime);
    let last: Vec<&str> = paths.iter().rev().take(2).map(String::as_str).collect();
    assert_eq!(last, ["/disconnect", "/job/job-1/result"]);
    let report = one_uptime.report().await?;
    assert_eq!(report["exitCode"], 0);
    // It asked for no more work.
    assert_eq!(one_uptime.to("/claim-next-job").len(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_command_that_goes_on_for_too_long_is_given_up() -> TestResult {
    let logs = LogCapture::start()?;
    let one_uptime = InMemory::with_job(job(), usual);
    let took = stopped_after(&one_uptime, HOUR, secs(1)).await?;
    assert!(is_about(took, secs(6)), "{took:?}");
    assert!(one_uptime.to("/job/job-1/result").is_empty());
    assert_eq!(one_uptime.to("/disconnect").len(), 1);
    let said = "What the agent was doing did not end in time";
    assert_eq!(count(&logs.text()?, "WARN", said), 1);
    Ok(())
}

/// Whatever OneUptime does, the agent has ended two seconds after its work has.
#[tokio::test(start_paused = true)]
async fn a_sign_off_that_is_not_answered_is_waited_for_no_longer_than_two_seconds() -> TestResult {
    let one_uptime = InMemory::with_job(job(), |seen| match seen.path.as_str() {
        "/disconnect" | "/job/job-1/result" => (HOUR, usual(seen).1),
        _ => usual(seen),
    });
    let took = stopped_after(&one_uptime, secs(3), secs(1)).await?;
    assert!(is_about(took, secs(8)), "{took:?}");
    Ok(())
}

/// One that OneUptime handled after the sign-off would make the agent look connected again.
#[tokio::test(start_paused = true)]
async fn a_heartbeat_on_its_way_is_answered_before_the_agent_signs_off() -> TestResult {
    let one_uptime = InMemory::new(|seen| match seen.path.as_str() {
        "/heartbeat" => (secs(4), usual(seen).1),
        _ => usual(seen),
    });
    let took = stopped_after(&one_uptime, Duration::ZERO, secs(31)).await?;
    assert!(is_about(took, secs(3)), "{took:?}");
    let (beats, signed_off) = (
        one_uptime.times("/heartbeat"),
        one_uptime.times("/disconnect"),
    );
    assert_eq!((beats.len(), signed_off.len()), (1, 1));
    assert!(signed_off[0] >= beats[0] + secs(4));
    Ok(())
}
