//! What is reported of a kubectl: one that was ended before it had finished, and one that printed
//! credentials.

use super::*;

/// What is reported of a reading, with `script` run as kubectl and `limit_ms` to finish in.
async fn run(script: &str, limit_ms: u64) -> Result<JobReport, Box<dyn std::error::Error>> {
    let read = json!(["get", "pods"]);
    run_job("AiInvestigation", &read, script, limit_ms).await
}

/// What is reported of a job of `origin` that asks for `args`.
async fn run_job(
    origin: &str,
    args: &Value,
    script: &str,
    limit_ms: u64,
) -> Result<JobReport, Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let kubectl = dir.path().join("kubectl");
    write_script(&kubectl, &format!("#!/bin/sh\n{script}\n"))?;
    let mut job = parse_claimed_k8s_job(&json!({
        "jobId": "j-1",
        "origin": origin,
        "stepType": "Kubectl",
        "payload": {"clusterIdentifier": "prod-k8s", "args": args}
    }))
    .ok_or("no job")?;
    job.timeout_ms = limit_ms;
    let mut executor = executor_in(dir.path(), &kubectl)?;
    executor.writes_off = None;
    let result = executor.execute(&job).await;
    // Nothing of the command stays behind.
    let left = fs::read_dir(dir.path().join(JOB_DIR_PARENT_NAME))?.count();
    assert_eq!(left, 0);
    Ok(result)
}

#[tokio::test]
async fn a_kubectl_stopped_at_its_time_limit_is_reported_with_what_it_had_printed() -> TestResult {
    let result = run("echo web-1 Running; echo reconnecting >&2; sleep 60", 2_000).await?;
    assert_eq!(
        result,
        JobReport {
            success: false,
            output: "[stdout]\nweb-1 Running\n\n[stderr]\nreconnecting\n".to_string(),
            exit_code: None,
            error_message: Some("Killed (timeout 2000ms)".to_string()),
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_that_never_heard_back_is_reported_with_what_to_check() -> TestResult {
    let result = run("sleep 60", 100).await?;
    assert_eq!(result.output, "");
    assert_eq!(result.exit_code, None);
    assert_eq!(
        result.error_message.as_deref(),
        Some("Killed (timeout 100ms): kubectl produced no output at all, so the in-cluster Kubernetes API server is probably unreachable from this agent. Check network policies that apply to the agent's pod.")
    );
    Ok(())
}

/// The cluster has taken what it was asked for as soon as it answers, long before kubectl ends.
#[tokio::test]
async fn a_change_stopped_at_its_time_limit_may_go_on_in_the_cluster() -> TestResult {
    let delete = json!(["delete", "pod", "web-1", "-n", "shop"]);
    for (script, printed) in [
        ("sleep 60", ""),
        ("echo web-1 deleted; sleep 60", "[stdout]\nweb-1 deleted\n"),
    ] {
        let result = run_job("AiRemediation", &delete, script, 1_000).await?;
        assert_eq!(result.output, printed);
        assert_eq!((result.success, result.exit_code), (false, None));
        assert_eq!(
            result.error_message.as_deref(),
            Some("Killed (timeout 1000ms). The change may already have reached the cluster, which goes on with it when kubectl is gone: read with kubectl get what the command changes before running it again.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_kubectl_that_a_signal_ended_is_told_as_one_that_started() -> TestResult {
    let result = run("kill -9 $$", 60_000).await?;
    assert!(!result.success);
    assert_eq!(result.exit_code, None);
    assert_eq!(
        result.error_message.as_deref(),
        Some("Killed (by a signal): kubectl did not come to its end.")
    );
    Ok(())
}

#[tokio::test]
async fn what_kubectl_printed_is_masked_before_it_is_reported() -> TestResult {
    let result = run(
        "echo 'GET /reset?token=a1b2&page=2'; echo 'error: unknown DB_PASSWORD=a1b2' >&2; exit 1",
        60_000,
    )
    .await?;
    assert_eq!(
        result,
        JobReport {
            success: false,
            output: "[stdout]\nGET /reset?token=[redacted]&page=2\n\n[stderr]\nerror: unknown DB_PASSWORD=[redacted]\n".to_string(),
            exit_code: Some(1),
            error_message: Some(
                "Exit code 1: error: unknown DB_PASSWORD=[redacted]".to_string()
            ),
        }
    );
    Ok(())
}

/// Nobody could wait for the end of this one: what is over a megabyte is dropped as it comes.
#[tokio::test]
async fn an_output_without_an_end_is_reported_up_to_a_megabyte() -> TestResult {
    let result = run("yes web-1 Running & exec yes reconnecting >&2", 2_000).await?;
    let error = result.error_message.as_deref();
    assert_eq!(error, Some("Killed (timeout 2000ms)"));
    let (stdout, stderr) = result
        .output
        .split_once("\n[stderr]\n")
        .ok_or("no errors")?;
    assert!(stdout.starts_with("[stdout]\nweb-1 Running\n"));
    assert!(stdout.ends_with(" bytes; stderr follows]"));
    assert!(stderr.starts_with("... [earlier stderr truncated]\n"));
    assert!(stderr.contains("\nreconnecting\n"));
    assert!(result.output.len() < MAX_OUTPUT_BYTES + 100);
    assert!(result.output.len() > MAX_OUTPUT_BYTES - 100);
    Ok(())
}
