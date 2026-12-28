//! A step that is left out of a policy leaves its wait: whoever comes after it
//! is paged as long after the first page as in the tool.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_domain_platform::tool_import::http::{
    HttpRequest, HttpResponse, ToolImportTransport, TransportError,
};
use ou_domain_platform::tool_import::runs::{self, ExecuteDeps, ExecuteOutcome};
use ou_domain_platform::tool_import::types::{
    NoteCode, ToolImportNote, ToolImportResourceKind as Kind,
};
use serde_json::{json, Value};

use crate::tool_import_world::{
    key, level, people_only, policy, rotation, rule, schedule, ImportWorld, TestResult,
};

/// What the notes say that the first step waits in the tool.
fn notes_of_a_first_wait(notes: &[ToolImportNote]) -> Vec<Value> {
    notes
        .iter()
        .filter(|note| note.code == NoteCode::PolicyFirstStepWaits)
        .filter_map(|note| Some(note.values.as_ref()?.get("minutes")?.clone()))
        .collect()
}

#[tokio::test]
async fn whoever_comes_after_a_step_that_is_left_out_is_paged_no_earlier() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    // Cat is not a person OneUptime can bring over.
    for person in &mut snapshot.people {
        if person.source_id == "Cat" {
            person.email = None;
        }
    }
    snapshot.policies = vec![
        policy(
            "Webhook",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &[], &[]),
                level(7.0, &["Bob"], &[]),
            ],
        ),
        policy(
            "Absent",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &["Cat"], &[]),
                level(7.0, &["Bob"], &[]),
            ],
        ),
        policy(
            "Last",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &["Bob"], &[]),
                level(20.0, &["Cat"], &[]),
            ],
        ),
    ];
    let (plan, report) = w.import(&snapshot).await?;
    for name in ["Webhook", "Absent"] {
        assert_eq!(
            w.rules(name).await?,
            vec![rule(15, &["Ann"], &[]), rule(7, &["Bob"], &[])],
            "{name}"
        );
    }
    assert_eq!(
        w.rules("Last").await?,
        vec![rule(5, &["Ann"], &[]), rule(30, &["Bob"], &[])]
    );
    for notes in (plan.items.iter().map(|item| &item.notes))
        .chain(report.items.iter().map(|item| &item.notes))
    {
        assert_eq!(notes_of_a_first_wait(notes), Vec::<Value>::new());
    }
    Ok(())
}

#[tokio::test]
async fn a_policy_whose_first_steps_are_left_out_says_how_long_they_waited() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    snapshot
        .schedules
        .push(schedule("Night", vec![rotation("Night", &["Cat"])]));
    let mut again = policy(
        "Again",
        vec![
            level(5.0, &[], &[]),
            level(10.0, &["Ann"], &[]),
            level(3.0, &["Bob"], &[]),
        ],
    );
    again.repeat_times = 2;
    let unticked = policy(
        "Unticked",
        vec![
            level(5.0, &[], &[]),
            level(20.0, &[], &["s-night"]),
            level(10.0, &["Ann"], &[]),
        ],
    );
    snapshot.policies = vec![again, unticked];
    let policies = ["p-again", "p-unticked"].map(|id| key(Kind::OnCallPolicy, id));

    let (run_id, plan) = w.read(&snapshot).await?;
    w.start(&run_id, &policies).await?;
    let report = w.work(&run_id).await?;

    // When the policy starts again, the tool waits for its first step again.
    assert_eq!(
        w.rules("Again").await?,
        vec![rule(10, &["Ann"], &[]), rule(8, &["Bob"], &[])]
    );
    assert_eq!(w.rules("Unticked").await?, vec![rule(10, &["Ann"], &[])]);

    let mut said = Vec::new();
    for policy in &policies {
        let previewed = plan.items.iter().find(|item| item.key == *policy);
        let reported = report.items.iter().find(|item| item.key == *policy);
        said.push((
            notes_of_a_first_wait(&previewed.ok_or("in the preview")?.notes),
            notes_of_a_first_wait(&reported.ok_or("in the report")?.notes),
        ));
    }
    // The preview offered the schedule of the second one; it was not ticked.
    assert_eq!(
        said,
        vec![
            (vec![Value::from(5)], vec![Value::from(5)]),
            (vec![Value::from(5)], vec![Value::from(25)]),
        ]
    );
    Ok(())
}

/// Mock PagerDuty transport returning a team whose name and description contain NUL bytes.
#[derive(Debug)]
struct FakePagerDutyTransport {
    team_name: String,
}

#[async_trait]
impl ToolImportTransport for FakePagerDutyTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let body = if request.url.contains("/teams") {
            json!({
                "teams": [{
                    "id": "T1",
                    "name": self.team_name,
                    "description": "Core\0payments\0team"
                }],
                "more": false
            })
        } else if request.url.contains("/users") {
            json!({ "users": [], "more": false })
        } else if request.url.contains("/schedules") {
            json!({ "schedules": [], "more": false })
        } else if request.url.contains("/escalation_policies") {
            json!({ "escalation_policies": [], "more": false })
        } else if request.url.contains("/services") {
            json!({ "services": [], "more": false })
        } else {
            json!({})
        };
        Ok(HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body_json: Some(body),
        })
    }
}

/// Regression for #21805: NUL bytes in a third-party tool's names or descriptions are stripped
/// during text cleaning so PostgreSQL JSONB accepts the snapshot and the read succeeds.
#[tokio::test]
async fn a_tool_with_nul_bytes_in_names_reads_cleanly() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let project_id = w.project_id.to_string();
    let user_id = w.user_id.to_string();
    let run_id = runs::start_read(
        &w.pool,
        &w.deps.settings,
        &project_id,
        &user_id,
        &json!({ "source": "PagerDuty", "apiKey": "pd-secret-key-123" }),
        Utc::now(),
    )
    .await?;

    let deps = ExecuteDeps {
        transport: Arc::new(FakePagerDutyTransport {
            team_name: "Pay\0ments".to_string(),
        }),
        guards_given_addresses: false,
        ..w.deps.clone()
    };
    let outcome = runs::execute_run(&deps, &run_id).await?;
    assert_eq!(outcome, ExecuteOutcome::Read);

    let run = runs::find_run(&w.pool, &project_id, &run_id)
        .await?
        .ok_or("run missing")?;
    assert_eq!(run.status, "ReadyToReview");
    let snapshot_text = run
        .snapshot
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default();
    assert!(snapshot_text.contains("Payments"), "{snapshot_text}");
    assert!(!snapshot_text.contains('\0'), "{snapshot_text}");
    Ok(())
}

/// Regression for #21805: if a database statement fails while saving a read or an import,
/// `execute_run` marks the run `Failed` immediately with its reason and unblocks the next import
/// for the project instead of leaving it stuck in `Reading` or `Importing` for 90 minutes.
#[tokio::test]
async fn a_database_error_during_read_or_import_fails_run_and_unblocks_next() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let project_id = w.project_id.to_string();
    let user_id = w.user_id.to_string();

    // 1. Refuse saving ReadyToReview during read_run.
    sqlx::query(
        r#"CREATE FUNCTION refuse_ready_to_review() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."status" = 'ReadyToReview' THEN
                   RAISE EXCEPTION 'simulated database failure on save';
               END IF;
               RETURN NEW;
           END;
           $$"#,
    )
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_ready_to_review_tr
               BEFORE UPDATE ON "ToolImportRun"
               FOR EACH ROW EXECUTE FUNCTION refuse_ready_to_review()"#,
    )
    .execute(&w.pool)
    .await?;

    let api_key = "pd-secret-token-xyz";
    let read_run_id = runs::start_read(
        &w.pool,
        &w.deps.settings,
        &project_id,
        &user_id,
        &json!({ "source": "PagerDuty", "apiKey": api_key }),
        Utc::now(),
    )
    .await?;
    let deps = ExecuteDeps {
        transport: Arc::new(FakePagerDutyTransport {
            team_name: "Payments".to_string(),
        }),
        guards_given_addresses: false,
        ..w.deps.clone()
    };
    let outcome = runs::execute_run(&deps, &read_run_id).await?;
    assert!(
        matches!(&outcome, ExecuteOutcome::Failed(msg) if msg.contains("simulated database failure")),
        "expected Failed outcome, got {outcome:?}"
    );

    let failed_read = runs::find_run(&w.pool, &project_id, &read_run_id)
        .await?
        .ok_or("read run missing")?;
    assert_eq!(failed_read.status, "Failed");
    assert!(failed_read.api_key.is_none());
    assert!(failed_read.completed_at.is_some());
    let read_err = failed_read.error.as_deref().unwrap_or_default();
    assert!(
        read_err.contains("simulated database failure"),
        "{read_err}"
    );
    assert!(
        !read_err.contains(api_key),
        "secret leaked in error: {read_err}"
    );

    // Immediately starting a new read in the same project succeeds (not blocked for 90 min).
    sqlx::query(r#"DROP TRIGGER refuse_ready_to_review_tr ON "ToolImportRun""#)
        .execute(&w.pool)
        .await?;
    sqlx::query(r#"DROP FUNCTION refuse_ready_to_review()"#)
        .execute(&w.pool)
        .await?;
    let next_read_id = runs::start_read(
        &w.pool,
        &w.deps.settings,
        &project_id,
        &user_id,
        &json!({ "source": "PagerDuty", "apiKey": "pd-next-key" }),
        Utc::now(),
    )
    .await?;
    assert_eq!(
        runs::execute_run(&deps, &next_read_id).await?,
        ExecuteOutcome::Read
    );

    // 2. Refuse saving Completed during import_run.
    let mut snapshot = people_only();
    snapshot.policies = vec![policy("Urgent", vec![level(5.0, &["Ann"], &[])])];
    let (import_run_id, _) = w.read(&snapshot).await?;
    w.start(&import_run_id, &[key(Kind::OnCallPolicy, "p-urgent")])
        .await?;

    sqlx::query(
        r#"CREATE FUNCTION refuse_completed() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."status" = 'Completed' THEN
                   RAISE EXCEPTION 'simulated database failure on complete';
               END IF;
               RETURN NEW;
           END;
           $$"#,
    )
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_completed_tr
               BEFORE UPDATE ON "ToolImportRun"
               FOR EACH ROW EXECUTE FUNCTION refuse_completed()"#,
    )
    .execute(&w.pool)
    .await?;

    let import_outcome = runs::execute_run(&w.deps, &import_run_id).await?;
    assert!(
        matches!(&import_outcome, ExecuteOutcome::Failed(msg) if msg.contains("simulated database failure on complete")),
        "expected Failed outcome, got {import_outcome:?}"
    );
    let failed_import = runs::find_run(&w.pool, &project_id, &import_run_id)
        .await?
        .ok_or("import run missing")?;
    assert_eq!(failed_import.status, "Failed");
    assert!(failed_import.completed_at.is_some());

    // Immediately starting another read is not blocked by the failed import.
    let unblocked = runs::start_read(
        &w.pool,
        &w.deps.settings,
        &project_id,
        &user_id,
        &json!({ "source": "PagerDuty", "apiKey": "pd-after-import-fail" }),
        Utc::now(),
    )
    .await;
    assert!(
        unblocked.is_ok(),
        "next import should not be blocked: {unblocked:?}"
    );
    Ok(())
}
