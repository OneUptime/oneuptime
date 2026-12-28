//! A disabled playbook is run by nobody until it is enabled again, and a run of it that has
//! started ends as it would have.

use super::{refusal, step, world, TestResult, World};
use ou_db_pg::{find_table, InteractionProps, PgRow};
use serde_json::{json, Map};
use uuid::Uuid;

impl World {
    /// Ana turns `playbook` on or off on its page.
    async fn turn(&self, playbook: Uuid, is_on: bool) -> TestResult {
        let table = find_table("SecurityPlaybook").ok_or("SecurityPlaybook")?;
        let mut change: PgRow = Map::new();
        change.insert("isEnabled".into(), json!(is_on));
        let props = self.props(self.ana).await?;
        self.service
            .update_one_by_id(table, playbook, change, None, &props)
            .await?;
        self.queued("").await?;
        Ok(())
    }

    async fn status_of(&self, run: Uuid) -> TestResult<String> {
        Ok(self.run_row(run).await?.0)
    }
}

#[tokio::test]
async fn a_disabled_playbook_is_run_by_nobody_until_it_is_enabled_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let note = step("note", "Add Case Note", json!({ "note": "Hello" }));
    let playbook = w.playbook("Notes", json!([note])).await?;
    w.turn(playbook, false).await?;

    let disabled = "This playbook is disabled. Enable it before running it.";
    assert_eq!(refusal(w.start(playbook).await), disabled);
    // OneUptime itself, as it starts one that runs by itself.
    let table = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    let mut run: PgRow = Map::new();
    run.insert("projectId".into(), json!(w.project));
    run.insert("securityCaseId".into(), json!(w.case));
    run.insert("securityPlaybookId".into(), json!(playbook));
    run.insert("trigger".into(), json!("Case Opened"));
    let root = InteractionProps::root();
    let started = w.service.create(table, run, &root, Vec::new()).await;
    assert_eq!(refusal(started), disabled);

    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityPlaybookRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 0);
    assert!(w.queued("").await?.is_empty());
    assert!(w.lines("PlaybookRun").await?.is_empty());

    w.turn(playbook, true).await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.status_of(run).await?, "Succeeded");
    assert_eq!(w.notes().await?, ["Hello"]);
    Ok(())
}

#[tokio::test]
async fn a_run_under_way_ends_as_it_would_have_when_its_playbook_is_disabled() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let mut isolate = step(
        "isolate",
        "Add Case Tasks",
        json!({ "tasks": ["Isolate db-1"] }),
    );
    isolate["requiresApproval"] = json!(true);
    let after = step("after", "Add Case Note", json!({ "note": "After" }));
    let contain = w.playbook("Contain", json!([isolate, after])).await?;
    let isolate_only = w.playbook("Isolate", json!([isolate])).await?;
    let (goes_on, cancelled) = (w.start(contain).await?, w.start(isolate_only).await?);
    assert_eq!(w.run_queued().await?, 2);
    for run in [goes_on, cancelled] {
        assert_eq!(w.status_of(run).await?, "Waiting for Approval");
    }

    w.turn(contain, false).await?;
    w.turn(isolate_only, false).await?;
    w.approve(goes_on).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.status_of(goes_on).await?, "Succeeded");
    assert_eq!(w.tasks().await?, [("Isolate db-1".to_string(), None)]);
    assert_eq!(w.notes().await?, ["After"]);

    let table = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    let mut cancel: PgRow = Map::new();
    cancel.insert("status".into(), json!("Cancelled"));
    let props = w.props(w.ana).await?;
    w.service
        .update_one_by_id(table, cancelled, cancel, None, &props)
        .await?;
    assert_eq!(w.status_of(cancelled).await?, "Cancelled");
    Ok(())
}
