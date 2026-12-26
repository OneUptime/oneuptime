//! What a job of a Runner or of an AI agent is told when it ran out of time.

use super::*;

/// A job nobody took in time and one whose Runner went quiet end with the reason their kind of
/// job is given: a step's, one a global Runner was to run, and a command of OneUptime AI's. A job
/// whose Runner still holds it goes on.
#[tokio::test]
async fn a_job_that_ran_out_of_time_says_who_did_not_answer() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, "Shop", false, false).await?;
    let now = Utc::now();
    let overdue = [
        (
            json!({ "status": "Pending", "stepType": "Bash" }),
            "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.",
        ),
        (
            json!({ "status": "Running", "stepType": "Bash" }),
            "The runbook agent stopped responding while this step was running. The agent may have crashed or lost its network connection — check that it is still online, then try running the runbook again.",
        ),
        (
            json!({ "status": "Pending", "stepType": "JavaScript", "runsOnGlobalRunner": true }),
            "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.",
        ),
        (
            json!({ "status": "Claimed", "stepType": "JavaScript", "runsOnGlobalRunner": true }),
            "The global Runner running this step stopped responding. It may have restarted. Check what the step was doing before you run the runbook again, or pick one of your own Runners for the step.",
        ),
        (
            json!({ "status": "Running", "stepType": "Kubectl", "origin": "AiRemediation" }),
            "The cluster's Runner stopped responding while this kubectl command was running — it may have restarted or lost its connection. What the command did is unknown. Check the cluster before running a change again.",
        ),
        (
            json!({
                "status": "Pending", "stepType": "ResourceCommand", "origin": "AiInvestigation",
                "resourceType": "DockerHost",
            }),
            "The Docker AI agent did not pick up the command in time (within 120s) — it may be offline, restarting or busy with other work. Nothing was run on the Docker host.",
        ),
    ];
    let job = |of: &Value, lease: DateTime<Utc>| {
        let mut job = json!({
            "script": "date", "stepId": "s1", "timeoutInMs": 60_000, "origin": "Runbook",
            "runsOnGlobalRunner": false,
            "createdAt": now - ChronoDuration::minutes(3),
            "claimDeadlineAt": now - ChronoDuration::minutes(1),
        });
        for (column, value) in of.as_object().into_iter().flatten() {
            job[column] = value.clone();
        }
        if job["status"] != "Pending" {
            job["leaseExpiresAt"] = json!(lease);
        }
        job
    };
    let mut told = Vec::new();
    for (of, reason) in &overdue {
        let row = job(of, now - ChronoDuration::minutes(1));
        let id = seed_row(&pool, &project.to_string(), "RunnerJob", row).await?;
        told.push((id, *reason));
    }
    let held = json!({ "status": "Running", "stepType": "Bash" });
    let held = job(&held, now + ChronoDuration::minutes(1));
    let held = seed_row(&pool, &project.to_string(), "RunnerJob", held).await?;

    let ended = timeout_stuck_runbook_executions(&test_deps(&pool), &JobDeadline::none()).await?;
    assert_eq!(ended, 6);
    let read = |id: String| {
        sqlx::query_as::<_, (String, Option<String>)>(
            r#"SELECT "status", "errorMessage" FROM "RunnerJob" WHERE "_id" = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&pool)
    };
    for (id, reason) in told {
        assert_eq!(
            read(id).await?,
            ("TimedOut".to_string(), Some(reason.to_string()))
        );
    }
    assert_eq!(read(held).await?, ("Running".to_string(), None));
    Ok(())
}
