use std::sync::Arc;

use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};
use ou_workflow::builder::{build_graph_from_draft, read_workflow_draft};
use sqlx::PgPool;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project's workflows, and a person who reads them with some permissions.
struct Project {
    pool: PgPool,
    id: Uuid,
    service: PgService,
}

impl Project {
    async fn on(pool: PgPool) -> Result<Self, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Checkout', 'checkout')"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ),
            pool,
            id,
        })
    }

    /// A workflow made `day` days into June, its graph saved four times.
    async fn workflow(&self, name: &str, day: u32, graph: &Value) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "graph", "graphRevision", "createdAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, $5, 4, $6::text::timestamptz)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(name)
        .bind(id.to_string())
        .bind(graph)
        .bind(format!("2026-06-{day:02}T00:00:00Z"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A run of a workflow, started at `hour` on the 20th of June.
    async fn run(
        &self,
        workflow: Uuid,
        hour: u32,
        status: &str,
        logs: &str,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkflowLog" ("_id", "version", "projectId", "workflowId", "workflowStatus", "logs", "createdAt", "startedAt", "completedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6::text::timestamptz, $6::text::timestamptz, $6::text::timestamptz + INTERVAL '90 seconds')"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(workflow)
        .bind(status)
        .bind(logs)
        .bind(format!("2026-06-20T{hour:02}:00:00Z"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// What somebody with `permission` is told.
    async fn read_as(&self, permission: &str, args: Value) -> Result<WorkflowsRead, DbError> {
        let mut props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(self.id.to_string()));
        props.user_tenant_access_permission.insert(
            self.id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
        );
        let reader = WorkflowReader {
            project_id: self.id,
            service: &self.service,
            props: &props,
        };
        query_workflows(&reader, &args.as_object().cloned().unwrap_or_default()).await
    }

    async fn read(&self, args: Value) -> Result<WorkflowsRead, DbError> {
        self.read_as("Viewer", args).await
    }
}

/// A workflow that writes `lines` to its log, one step each.
fn graph(lines: &[&str]) -> Value {
    let mut steps = vec![json!({ "id": "start", "componentId": "manual" })];
    steps.extend(lines.iter().enumerate().map(|(index, line)| {
        json!({ "id": format!("log-{index}"), "componentId": "log", "arguments": { "value": line } })
    }));
    let connections: Vec<Value> = (0..lines.len())
        .map(|index| match index {
            0 => json!({ "from": "start", "to": "log-0" }),
            _ => json!({ "from": format!("log-{}", index - 1), "to": format!("log-{index}") }),
        })
        .collect();
    let draft = json!({ "steps": steps, "connections": connections });
    build_graph_from_draft(
        &read_workflow_draft(&draft.as_object().cloned().unwrap_or_default()),
        &mut || Uuid::new_v4().to_string(),
    )
}

#[tokio::test]
async fn the_list_says_how_the_last_runs_of_each_workflow_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::on(pool).await?;
    let tell = project.workflow("Tell Slack", 2, &graph(&["Hi"])).await?;
    let idle = project.workflow("Idle", 1, &graph(&["Hi"])).await?;
    let archived = project.workflow("Old", 3, &graph(&["Hi"])).await?;
    sqlx::query(r#"UPDATE "Workflow" SET "isEnabled" = FALSE, "isArchived" = ("_id" = $1) WHERE "_id" <> $2"#)
        .bind(archived)
        .bind(tell)
        .execute(&project.pool)
        .await?;
    project.run(tell, 9, "Error", "").await?;
    project.run(tell, 10, "Timeout", "").await?;
    project.run(tell, 11, "Success", "").await?;

    // An archived workflow never runs, so it is not in the list.
    let read = project.read(json!({})).await?;
    assert_eq!(
        read.text,
        format!(
            "- id={tell} | name=Tell Slack | enabled=true | lastRunStatus=Success | lastRunAt=2026-06-20T11:00:00.000Z | recentRuns=3 | recentFailures=2\n- id={idle} | name=Idle | enabled=false | recentRuns=0 | recentFailures=0"
        )
    );
    assert_eq!((read.row_count, &read.steps_shown), (2, &None));

    // A page of it says that there is more.
    let first = project.read(json!({ "limit": 1 })).await?;
    assert_eq!(first.row_count, 1);
    assert!(
        first.text.starts_with(&format!(
            "Showing rows 1\u{2013}1 of 2 total. Pass skip to page further.\n- id={tell} |"
        )),
        "{}",
        first.text
    );
    let last = project.read(json!({ "skip": 1 })).await?;
    assert!(
        last.text.starts_with(&format!(
            "Showing rows 2\u{2013}2 of 2 total. Pass skip to page further.\n- id={idle} |"
        )),
        "{}",
        last.text
    );
    Ok(())
}

#[tokio::test]
async fn a_workflow_is_read_with_its_last_runs_and_the_end_of_a_failed_ones_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::on(pool).await?;
    let tell = project.workflow("Tell Slack", 2, &graph(&["Hi"])).await?;
    let failed = project
        .run(
            tell,
            9,
            "Error",
            &format!("{}\nSlack answered 404", "a line ".repeat(100)),
        )
        .await?;
    let fine = project.run(tell, 10, "Success", "All went well").await?;
    let tried = project.run(tell, 11, "Waiting", "").await?;
    sqlx::query(
        r#"UPDATE "WorkflowLog" SET "isTestRun" = TRUE, "completedAt" = NULL, "resumeAt" = '2026-06-21T00:00:00Z' WHERE "_id" = $1"#,
    )
    .bind(tried)
    .execute(&project.pool)
    .await?;

    let read = project
        .read(json!({ "workflowId": tell.to_string() }))
        .await?;
    assert_eq!((read.row_count, &read.steps_shown), (4, &None));
    let lines: Vec<&str> = read.text.lines().collect();
    assert_eq!(
        lines[..3],
        [
            format!("- record=workflow | id={tell} | name=Tell Slack | enabled=true | createdAt=2026-06-02T00:00:00.000Z"),
            format!("- record=run | runId={tried} | status=Waiting | startedAt=2026-06-20T11:00:00.000Z | resumeAt=2026-06-21T00:00:00.000Z | testRun=true"),
            format!("- record=run | runId={fine} | status=Success | startedAt=2026-06-20T10:00:00.000Z | completedAt=2026-06-20T10:01:30.000Z | durationSeconds=90"),
        ]
    );
    assert!(
        lines[3].starts_with(&format!("- record=run | runId={failed} | status=Error |")),
        "{}",
        read.text
    );
    // Its end, where the failure is, and not the whole of it.
    assert!(read.text.contains("logTail=\u{2026} "), "{}", read.text);
    assert!(read.text.contains("Slack answered 404"), "{}", read.text);
    assert!(read.text.len() < 1_500, "{}", read.text);

    let one = project
        .read(json!({ "workflowId": tell.to_string(), "runsLimit": 1 }))
        .await?;
    assert_eq!(one.row_count, 2);

    sqlx::query(r#"UPDATE "Workflow" SET "isArchived" = TRUE"#)
        .execute(&project.pool)
        .await?;
    let read = project
        .read(json!({ "workflowId": tell.to_string() }))
        .await?;
    assert!(
        read.text.starts_with("This workflow is archived, so it does not run from any trigger. Unarchive it to run it again.\n- record=workflow |"),
        "{}",
        read.text
    );
    assert!(read.text.contains(" | archived=true | "), "{}", read.text);

    for nobodys in [Uuid::new_v4().to_string(), "tell-slack".to_string()] {
        let read = project
            .read(json!({ "workflowId": nobodys, "includeSteps": true }))
            .await?;
        assert_eq!(read.text, "(no rows found)");
        assert_eq!((read.row_count, &read.steps_shown), (0, &None));
    }
    Ok(())
}

/// What a read's source is called, in words, and what the answer shows of it.
fn shown(read: &WorkflowsRead) -> (&str, Value, Value) {
    let details = &read.details;
    let mut widget = details.widget.clone().unwrap_or_default();
    // The page it opens is its source's.
    assert_eq!(widget["data"]["link"], json!(details.target));
    if let Some(data) = widget["data"].as_object_mut() {
        data.remove("link");
        data.remove("columns");
    }
    let words = details.words.clone().unwrap_or_default();
    (&details.label, words, widget["data"].take())
}

#[tokio::test]
async fn an_answer_shows_the_workflows_that_were_read_and_how_they_ran() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::on(pool).await?;
    let tell = project.workflow("Tell Slack", 2, &graph(&["Hi"])).await?;
    let idle = project.workflow("Idle", 1, &graph(&["Hi"])).await?;
    sqlx::query(
        r#"UPDATE "Workflow" SET "isEnabled" = FALSE, "description" = 'Nightly' WHERE "_id" = $1"#,
    )
    .bind(idle)
    .execute(&project.pool)
    .await?;
    project.run(tell, 10, "Success", "").await?;

    let list = project.read(json!({})).await?;
    let title =
        json!({ "template": "Workflows ({{count}})", "values": { "count": { "figure": 2 } } });
    let word = |term: &str| json!({ "term": term });
    let ran = json!({
        "name": "Tell Slack", "enabled": "Yes", "lastRunStatus": "Executed",
        "lastRunAt": "2026-06-20T10:00:00.000Z", "recentFailures": 0,
    });
    assert_eq!(
        shown(&list),
        (
            "Workflows (2 found)",
            json!({
                "template": "Workflows ({{count}} found)", "values": { "count": { "figure": 2 } },
            }),
            json!({
                "rows": [ran, { "name": "Idle", "enabled": "No", "recentFailures": 0 }],
                "tableWords": {
                    "title": title,
                    "description": {
                        "template": "Run outcomes from the last {{count}} runs across these workflows",
                        "values": { "count": { "figure": 50 } },
                    },
                    "cells": [
                        { "enabled": word("Yes"), "lastRunStatus": word("Executed") },
                        { "enabled": word("No") },
                    ],
                },
            })
        )
    );
    let page = project.read(json!({ "limit": 1 })).await?;
    assert_eq!(shown(&page).0, "Workflows (showing 1 of 2)");

    let one = project
        .read(json!({ "workflowId": tell.to_string() }))
        .await?;
    let (label, words, table) = shown(&one);
    assert_eq!(label, "Workflow \"Tell Slack\" (1 recent run)");
    assert_eq!(words["count"], 1);
    assert_eq!(
        table,
        json!({
            "rows": [{
                "status": "Executed", "startedAt": "2026-06-20T10:00:00.000Z",
                "completedAt": "2026-06-20T10:01:30.000Z", "durationSeconds": 90,
            }],
            "tableWords": {
                "title": {
                    "template": "Workflow \"{{name}}\" — recent runs",
                    "values": { "name": "Tell Slack" },
                },
                "cells": [{ "status": word("Executed") }],
            },
        })
    );

    // One that has not run is its card, and so is one whose runs are not the reader's to read:
    // that it has none is not said of it.
    let of_idle = json!({ "workflowId": idle.to_string() });
    let idle = project.read(of_idle.clone()).await?;
    let (label, _, card) = shown(&idle);
    assert_eq!(label, "Workflow \"Idle\" (0 recent runs)");
    assert_eq!(card["subheading"], "Nightly");
    let enabled = json!({ "label": "Enabled", "value": "No" });
    assert_eq!(
        card["fields"],
        json!([enabled, { "label": "Recent runs", "value": "0" }])
    );
    let unread = project.read_as("ReadWorkflow", of_idle).await?;
    let (label, _, card) = shown(&unread);
    assert_eq!(
        (label, &card["fields"]),
        ("Workflow Idle", &json!([enabled]))
    );
    let list = project.read_as("ReadWorkflow", json!({})).await?;
    assert_eq!(
        shown(&list).2["rows"],
        json!([{ "name": "Tell Slack", "enabled": "Yes" }, { "name": "Idle", "enabled": "No" }])
    );
    Ok(())
}

#[tokio::test]
async fn the_steps_of_a_workflow_are_shown_whole_or_not_at_all() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::on(pool).await?;
    let short = graph(&["Started by ada@example.com"]);
    let id = project.workflow("Tell Slack", 2, &short).await?;
    let read = project
        .read(json!({ "workflowId": id.to_string(), "includeSteps": true }))
        .await?;
    assert!(
        read.text.ends_with("\nIts steps and connections, as update_workflow takes them:\n{\"steps\":[{\"id\":\"start\",\"componentId\":\"manual\",\"arguments\":{}},{\"id\":\"log-0\",\"componentId\":\"log\",\"arguments\":{\"value\":\"Started by [redacted-email]\"}}],\"connections\":[{\"from\":\"start\",\"to\":\"log-0\",\"fromOutput\":\"success\"}]}"),
        "{}",
        read.text
    );
    // What a later change is held to is the workflow as it is saved.
    assert_eq!(
        read.steps_shown,
        Some(StepsShown {
            workflow_id: id,
            graph: Some(short),
            graph_revision: 4,
        })
    );

    let line = "all is well ".repeat(80);
    let long = graph(&vec![line.as_str(); 60]);
    let id = project.workflow("Long", 3, &long).await?;
    let read = project
        .read(json!({ "workflowId": id.to_string(), "includeSteps": true }))
        .await?;
    assert_eq!(read.steps_shown, None);
    assert_eq!(
        read.text,
        format!("- record=workflow | id={id} | name=Long | enabled=true | createdAt=2026-06-03T00:00:00.000Z\nThis workflow's steps are too long to read here, so they cannot be changed with update_workflow. Tell the user to change them in its Builder.")
    );
    Ok(())
}

#[tokio::test]
async fn somebody_who_may_not_read_the_runs_reads_the_workflows_all_the_same() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::on(pool).await?;
    let tell = project.workflow("Tell Slack", 2, &graph(&["Hi"])).await?;
    project.run(tell, 9, "Error", "It failed").await?;

    let list = project.read_as("ReadWorkflow", json!({})).await?;
    assert_eq!(
        list.text,
        format!("- id={tell} | name=Tell Slack | enabled=true\nThe user may not read the runs of workflows, so this does not say how they ran.")
    );
    let one = project
        .read_as(
            "ReadWorkflow",
            json!({ "workflowId": tell.to_string(), "includeSteps": true }),
        )
        .await?;
    assert!(
        one.text.contains("createdAt=2026-06-02T00:00:00.000Z\nThe user may not read the runs of workflows, so this does not say how they ran.\nIts steps and connections,"),
        "{}",
        one.text
    );
    assert!(one.steps_shown.is_some());

    // Who may not read the workflows is told so.
    let refused = project.read_as("ReadWorkflowLog", json!({})).await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );
    Ok(())
}
