//! A step that ends on an error in OneUptime's own code failed, as one that could not be taken:
//! the run says so at once, and goes on after it where the step says to.

use super::{step, world, TestResult};
use ou_runtime::faults::ENDED_ON_OWN_FAULT;
use serde_json::json;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn a_step_that_ends_on_an_error_of_the_servers_own_fails_as_a_step_does() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    w.mailbox.1.store(true, Ordering::Relaxed);
    let email_people = json!({ "userIds": [w.ben.to_string()] });
    let mut tell = step("tell", "Email People", email_people);

    let after = step("after", "Add Case Note", json!({ "note": "After" }));
    let playbook = w
        .playbook("Stops", json!([tell.clone(), after.clone()]))
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, index, results, error) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Failed", 1));
    assert_eq!(results[0]["error"], json!(ENDED_ON_OWN_FAULT));
    let why = format!("Step 1 (Email people) failed: {ENDED_ON_OWN_FAULT}");
    assert_eq!(error, Some(why));
    assert_eq!(w.step_statuses(run).await?, ["Failed", "Pending"]);
    assert!(w.notes().await?.is_empty());

    // Carry On If It Fails.
    tell["continueOnFailure"] = json!(true);
    let playbook = w.playbook("Goes on", json!([tell, after])).await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, index, results, error) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index, error), ("Succeeded", 2, None));
    assert_eq!(results[0]["error"], json!(ENDED_ON_OWN_FAULT));
    assert_eq!(w.step_statuses(run).await?, ["Failed", "Succeeded"]);
    assert_eq!(w.notes().await?, ["After"]);

    let ended: Vec<String> = w
        .lines("PlaybookRun")
        .await?
        .into_iter()
        .filter(|line| !line.contains("Started"))
        .collect();
    assert_eq!(
        ended,
        [
            "❌ Playbook **Stops** stopped: step 1 (Email people) failed.",
            "🏁 Playbook **Goes on** finished: 1 step ran, 1 failed and the run went on.",
        ]
    );
    Ok(())
}
