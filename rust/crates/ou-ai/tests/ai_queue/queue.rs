//! The poller and the sweep of silent runs.

use ou_ai::ai_rules::RuleEntity;
use ou_ai::run_queue::begin_elsewhere;
use ou_ai::{apply_rules_to_new_record, process_queued_runs, settle_stale_runs, QueuedAiRun};
use serde_json::json;

use crate::support::{fixture, minutes_ago, seed_project, SeedRun, TestResult};

const INVESTIGATION: SeedRun<'static> = SeedRun {
    run_type: "Investigation",
    status: "Running",
    incident: None,
    attempts: 1,
    at: chrono::DateTime::<chrono::Utc>::MIN_UTC,
};

#[tokio::test]
async fn a_silent_run_is_tried_again_once_then_ends_and_lets_its_fixes_go_on() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("Checkout is down").await?;
    apply_rules_to_new_record(&f.pool, f.project, RuleEntity::Incident, incident, true).await?;
    assert_eq!(
        f.decisions(incident).await?,
        vec![("WaitingForInvestigation".to_string(), vec![])]
    );
    let seed = SeedRun {
        incident: Some(incident),
        at: minutes_ago(20),
        ..INVESTIGATION
    };
    let first = f.run(seed).await?;
    let last = f
        .run(SeedRun {
            attempts: 2,
            ..seed
        })
        .await?;
    // Work that changes things writes down each change first, so it is tried again too.
    let fix = f
        .run(SeedRun {
            run_type: "RemediationExecution",
            incident: None,
            ..seed
        })
        .await?;
    let heard_of = f
        .run(SeedRun {
            at: minutes_ago(5),
            ..seed
        })
        .await?;

    assert_eq!(settle_stale_runs(&f.pool).await?, 3);
    for run in [first, fix] {
        let (status, error) = f.status(run).await?;
        assert_eq!(status, "Queued");
        assert_eq!(
            error,
            "Attempt 1 stopped reporting progress (the server processing it may have restarted) and the run was requeued."
        );
        assert_eq!(
            f.attempt_ends(run).await?,
            vec![(
                "AttemptEnded".to_string(),
                json!({"outcome": "Stalled", "failureKind": "ServerStopped", "attempt": 1, "maxAttempts": 2})
            )]
        );
    }
    assert_eq!(f.status(heard_of).await?.0, "Running");

    let (status, error) = f.status(last).await?;
    assert_eq!(status, "Stale");
    assert!(
        error.contains("after exhausting its retry attempts"),
        "{error}"
    );
    assert_eq!(
        f.attempt_ends(last).await?,
        vec![(
            "RunFailed".to_string(),
            json!({"outcome": "GaveUp", "failureKind": "ServerStopped", "attempt": 2, "maxAttempts": 2})
        )]
    );
    // The rules that fix waited for the investigation; with none set up and no linked
    // clusters or resources, the AI lanes record none linked and nothing is fixed.
    assert_eq!(
        f.decisions(incident).await?,
        vec![(
            "Evaluated".to_string(),
            vec![
                "ClusterNoneLinked".to_string(),
                "ResourceNoneLinked".to_string(),
            ]
        )]
    );
    Ok(())
}

/// A server that shuts down hands its run back (#18303): the activity says why the attempt ended,
/// another server is sent the run at once, though the job of the first one is not over yet, and
/// the run has as many attempts as one that no server handed back.
#[tokio::test]
async fn a_run_that_was_handed_back_goes_on_at_once_with_all_its_attempts() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let run = f
        .run(SeedRun {
            status: "Queued",
            attempts: 0,
            at: minutes_ago(1),
            ..INVESTIGATION
        })
        .await?;
    process_queued_runs(&f.pool).await?;
    sqlx::query(r#"UPDATE "ou_jobs" SET status = 'running'"#)
        .execute(&f.pool)
        .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "attemptCount" = 1, "handedBackCount" = 1 WHERE "_id" = $1"#)
        .bind(run)
        .execute(&f.pool)
        .await?;

    let claimed = QueuedAiRun::load(&f.pool, run).await?.ok_or("the run")?;
    begin_elsewhere(&f.pool, &claimed).await;

    let handed_back = (
        "AttemptEnded".to_string(),
        json!({"outcome": "HandedBack", "failureKind": "ServerStopped"}),
    );
    assert_eq!(f.attempt_ends(run).await?, vec![handed_back.clone()]);
    let twice = [run.to_string(), run.to_string()];
    assert_eq!(f.sent().await?, twice);
    // It is not sent a third time while that job waits.
    process_queued_runs(&f.pool).await?;
    assert_eq!(f.sent().await?, twice);

    // The server that takes it goes silent: that was the first of its two attempts.
    sqlx::query(
        r#"UPDATE "AIRun" SET status = 'Running', "attemptCount" = 2, "lastHeartbeatAt" = $2
            WHERE "_id" = $1"#,
    )
    .bind(run)
    .bind(minutes_ago(20))
    .execute(&f.pool)
    .await?;
    assert_eq!(settle_stale_runs(&f.pool).await?, 1);
    assert_eq!(f.status(run).await?.0, "Queued");
    let stalled = (
        "AttemptEnded".to_string(),
        json!({"outcome": "Stalled", "failureKind": "ServerStopped", "attempt": 1, "maxAttempts": 2}),
    );
    assert_eq!(f.attempt_ends(run).await?, vec![handed_back, stalled]);
    Ok(())
}

#[tokio::test]
async fn an_answer_nobody_writes_any_more_ends_saying_why() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let run = f
        .run(SeedRun {
            run_type: "Chat",
            at: minutes_ago(13),
            ..INVESTIGATION
        })
        .await?;
    let user: uuid::Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, slug, name, email) VALUES (1, $1, 'Asker', $1 || '@example.com') RETURNING "_id""#,
    )
    .bind(format!("asker-{}", uuid::Uuid::new_v4().simple()))
    .fetch_one(&f.pool)
    .await?;
    let conversation: uuid::Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIConversation" (version, "projectId", "createdByUserId") VALUES (1, $1, $2) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(user)
    .fetch_one(&f.pool)
    .await?;
    let message: uuid::Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIConversationMessage" (version, "projectId", "conversationId", "userId", role, status, "aiRunId")
           VALUES (1, $1, $2, $3, 'Assistant', 'InProgress', $4) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(conversation)
    .bind(user)
    .bind(run)
    .fetch_one(&f.pool)
    .await?;

    assert_eq!(settle_stale_runs(&f.pool).await?, 1);
    assert_eq!(f.status(run).await?.0, "Stale");
    let (status, error): (String, String) = sqlx::query_as(
        r#"SELECT status, "errorMessage" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(message)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(status, "Error");
    assert_eq!(
        error,
        "This response was interrupted because the server processing it restarted. Please ask again."
    );
    Ok(())
}

#[tokio::test]
async fn what_waited_too_long_expires_and_no_backlog_hides_another_project() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("Search is slow").await?;
    apply_rules_to_new_record(&f.pool, f.project, RuleEntity::Incident, incident, true).await?;
    let queued = SeedRun {
        status: "Queued",
        attempts: 0,
        at: minutes_ago(35),
        ..INVESTIGATION
    };
    let late = f
        .run(SeedRun {
            incident: Some(incident),
            ..queued
        })
        .await?;
    let code_fix = f
        .run(SeedRun {
            run_type: "CodeFix",
            ..queued
        })
        .await?;
    // Tried again a moment ago: its time in the queue counts from then.
    let retried = f.run(queued).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "retryAt" = now() WHERE "_id" = $1"#)
        .bind(retried)
        .execute(&f.pool)
        .await?;
    let later = f
        .run(SeedRun {
            at: minutes_ago(1),
            ..queued
        })
        .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "retryAt" = now() + interval '5 minutes' WHERE "_id" = $1"#)
        .bind(later)
        .execute(&f.pool)
        .await?;
    // A backlog older than another project's only run.
    for _ in 0..12 {
        f.run(SeedRun {
            at: minutes_ago(10),
            ..queued
        })
        .await?;
    }
    let other = seed_project(&f.pool).await?;
    let theirs = f
        .run_of(
            other,
            SeedRun {
                at: minutes_ago(2),
                ..queued
            },
        )
        .await?;

    process_queued_runs(&f.pool).await?;

    let (status, error) = f.status(late).await?;
    assert_eq!(status, "Cancelled");
    assert!(
        error.starts_with("Expired in the investigation queue after 30 minutes"),
        "{error}"
    );
    assert_eq!(
        f.decisions(incident).await?[0].0,
        "Evaluated",
        "an investigation that never ran does not hold its fixes back"
    );
    for run in [code_fix, retried, later] {
        assert_eq!(f.status(run).await?.0, "Queued");
    }
    let sent = f.sent().await?;
    assert!(sent.contains(&retried.to_string()), "{sent:?}");
    assert!(sent.contains(&theirs.to_string()), "{sent:?}");
    for run in [late, code_fix, later] {
        assert!(!sent.contains(&run.to_string()), "{sent:?}");
    }

    // A run whose job still waits is not sent twice.
    process_queued_runs(&f.pool).await?;
    let again = f.sent().await?;
    assert_eq!(
        again
            .iter()
            .filter(|run| **run == theirs.to_string())
            .count(),
        1
    );
    Ok(())
}
