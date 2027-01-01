//! A fix of changes through the project's MCP servers: made once a person approved it (Node's
//! `McpRemediationRunner.executeApprovedCalls`), against the fake MCP server on this machine and
//! PostgreSQL. What is checked is what was sent to the server, what the fix keeps of it, and what
//! its incident's feed says.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_ai::store::memory::InMemoryProject;
use ou_db_pg::workspace_messaging::NoopWorkspaceMessaging;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::{encryption_secret, Backing, Stores, TestResult, PROJECT};
use crate::external_mcp_client::{fake_mcp, settings_reaching_loopback, Answers, FakeMcp, TOKEN};
use crate::external_mcp_runner::{ingress_and_runner, run_jobs_during, runner_reaching_loopback};
use crate::hooks::{object, registry, service, table};

type Failure = Box<dyn std::error::Error>;

/// A project with an open incident, and the fake server as one of its MCP servers.
struct Fixture {
    _stores: Stores,
    pool: PgPool,
    fake: FakeMcp,
    server: Uuid,
    incident: Uuid,
    services: RemediationServices,
}

async fn fixture() -> Result<Option<Fixture>, Failure> {
    let Some(stores) = Stores::postgres_with(registry()?).await? else {
        return Ok(None);
    };
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let Backing::Postgres {
        pool, service: db, ..
    } = &stores.backing
    else {
        return Err("not on PostgreSQL".into());
    };
    let (pool, db): (PgPool, Arc<PgService>) = (pool.clone(), Arc::clone(db));
    let fake = fake_mcp(Answers::Json, Some(format!("Bearer {TOKEN}"))).await?;
    let created = service(&stores)?
        .create(
            table("ExternalMcpServer")?,
            object(json!({
                "projectId": PROJECT.to_string(), "name": "kagent", "url": fake.url,
                "authType": "BearerToken", "bearerToken": TOKEN, "isEnabled": true,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let server = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let state: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
            VALUES (1, $1, 'Identified', 'identified', '#ef4444', 1, TRUE) RETURNING "_id""##,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
            VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id""##,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    let incident: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Checkout is down', 'checkout-is-down', $2, $3) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(state)
    .bind(severity)
    .fetch_one(&pool)
    .await?;
    let access = ExternalMcpAccess {
        store: Arc::new(PgExternalMcpServerStore::new(
            pool.clone(),
            Arc::clone(&db),
            encryption_secret(),
            None,
        )),
        settings: settings_reaching_loopback(),
    };
    let services = RemediationServices::new(pool.clone(), db, Arc::new(NoopWorkspaceMessaging))
        .with_external_mcp(Some(access));
    Ok(Some(Fixture {
        _stores: stores,
        pool,
        fake,
        server,
        incident,
        services,
    }))
}

impl Fixture {
    /// One change of a plan, on the fake server.
    fn call(&self, sequence: i64, tool: &str, arguments: Value, status: &str) -> Value {
        json!({
            "sequence": sequence, "serverId": self.server.to_string(),
            "serverNameSnapshot": "kagent", "toolName": tool, "arguments": arguments,
            "status": status,
        })
    }

    /// A fix of the incident whose changes are `calls`, as `status` with its verification
    /// `verification` until `deadline`.
    async fn fix(
        &self,
        status: &str,
        verification: &str,
        deadline: chrono::DateTime<Utc>,
        calls: Vec<Value>,
    ) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", status,
                   "executionMode", "suggestionType", "ruleNameSnapshot", "mcpToolCallPlan",
                   "verificationStatus", "verificationDeadlineAt", "approvedAt")
               VALUES (1, $1, $2, $3, 'Suggest', 'McpToolCalls', 'Fix checkout', $4, $5, $6, now())
               RETURNING "_id""#,
        )
        .bind(PROJECT)
        .bind(self.incident)
        .bind(status)
        .bind(json!({ "calls": calls }))
        .bind(verification)
        .bind(deadline)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn column(&self, id: Uuid, column: &str) -> Result<Value, Failure> {
        let row: Value = sqlx::query_scalar(
            r#"SELECT to_jsonb(s) FROM "AutoRemediationSuggestion" s WHERE s."_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.get(column).cloned().unwrap_or(Value::Null))
    }

    async fn feed(&self) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1
                AND "incidentFeedEventType" = 'AutoRemediation' ORDER BY "createdAt""#,
        )
        .bind(self.incident)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The tools the fake was called with, in order: each name and its arguments.
    fn calls_sent(&self) -> Vec<(String, Value)> {
        self.fake
            .seen_rpc("tools/call")
            .iter()
            .map(|seen| {
                let params = seen.json()["params"].clone();
                (
                    params["name"].as_str().unwrap_or_default().to_string(),
                    params["arguments"].clone(),
                )
            })
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_fix_makes_exactly_its_changes_in_order_and_keeps_what_each_answered(
) -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    let fix = f
        .fix(
            "Approved",
            "Pending",
            Utc::now() + Duration::minutes(15),
            vec![
                f.call(1, "restart_deployment", json!({"name": "web"}), "Proposed"),
                f.call(2, "list_namespaces", json!({}), "Proposed"),
            ],
        )
        .await?;
    run_approved_plan(&f.services, fix).await;

    assert_eq!(
        f.calls_sent(),
        [
            ("restart_deployment".to_string(), json!({"name": "web"})),
            ("list_namespaces".to_string(), json!({})),
        ]
    );
    let plan = f.column(fix, "mcpToolCallPlan").await?;
    for call in plan["calls"].as_array().ok_or("no calls")? {
        assert_eq!(call["status"], json!("Succeeded"), "{call}");
        assert!(call["startedAt"].is_string() && call["completedAt"].is_string());
        let answer = call["resultText"].as_str().unwrap_or_default();
        assert!(answer.contains("was called with"), "{answer}");
        // The server's own sign-in is kept out of what is kept of its answer.
        assert!(!answer.contains(TOKEN), "{answer}");
    }
    assert_eq!(
        f.feed().await?,
        ["⚡ **The approved fix through MCP servers was made** (2 changes). Verification is watching the monitors for recovery."]
    );

    // Made once: the job again sends nothing more.
    run_approved_plan(&f.services, fix).await;
    assert_eq!(f.calls_sent().len(), 2);
    Ok(())
}

/// A change sent through the project's Runner is kept as the run's that proposed it: who reads
/// what was sent and answered is who reads the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_made_through_a_runner_is_kept_as_the_run_s_that_proposed_it() -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    let (ingress, runner_id) = ingress_and_runner(&f.pool).await?;
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "headers" = $2 WHERE "_id" = $1"#)
        .bind(f.server)
        .bind(json!({"_oneuptimeRunnerProxy": {
            "runnerId": runner_id.to_string(), "transportMode": "PrivateHttp",
            "targetUrl": f.fake.url, "allowPrivateNetwork": true,
        }}))
        .execute(&f.pool)
        .await?;
    let change = f.call(1, "restart_deployment", json!({"name": "web"}), "Proposed");
    let deadline = Utc::now() + Duration::minutes(15);
    let fix = f.fix("Approved", "Pending", deadline, vec![change]).await?;
    let run: Uuid = sqlx::query_scalar(
        r#"WITH run AS (
               INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
               VALUES (1, $1, 'RemediationExecution', 'Completed', $2) RETURNING "_id")
           UPDATE "AutoRemediationSuggestion" SET "aiRunId" = (SELECT "_id" FROM run)
            WHERE "_id" = $3 RETURNING "aiRunId""#,
    )
    .bind(PROJECT)
    .bind(f.incident)
    .bind(fix)
    .fetch_one(&f.pool)
    .await?;

    let services = f.services.clone();
    let made = tokio::spawn(async move { run_approved_plan(&services, fix).await });
    let runner = runner_reaching_loopback()?;
    let jobs = run_jobs_during(&made, &ingress, runner_id, &runner).await?;
    made.await?;
    assert_eq!(
        f.calls_sent(),
        [("restart_deployment".to_string(), json!({"name": "web"}))]
    );
    let kept_for: Vec<Option<Uuid>> = sqlx::query_scalar(r#"SELECT "aiRunId" FROM "RunnerJob""#)
        .fetch_all(&f.pool)
        .await?;
    assert_eq!(kept_for, vec![Some(run); jobs.len()]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_whose_server_was_turned_off_is_not_made_and_the_rest_are_skipped() -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(f.server)
        .execute(&f.pool)
        .await?;
    let fix = f
        .fix(
            "Approved",
            "Pending",
            Utc::now() + Duration::minutes(15),
            vec![
                f.call(1, "restart_deployment", json!({"name": "web"}), "Proposed"),
                f.call(2, "list_namespaces", json!({}), "Proposed"),
            ],
        )
        .await?;
    run_approved_plan(&f.services, fix).await;
    assert!(f.calls_sent().is_empty());
    let plan = f.column(fix, "mcpToolCallPlan").await?;
    assert_eq!(plan["calls"][0]["status"], json!("Failed"));
    assert_eq!(
        plan["calls"][0]["errorMessage"],
        json!("The MCP server \"kagent\" was turned off or removed, so the change was not made.")
    );
    assert_eq!(plan["calls"][1]["status"], json!("Skipped"));
    assert_eq!(
        plan["calls"][1]["errorMessage"],
        json!("Skipped because an earlier change failed.")
    );
    assert_eq!(
        f.feed().await?,
        ["⚠️ **The approved fix through MCP servers did not complete** — a change failed, and the changes after it were skipped. Review them on the Remediation card."]
    );

    // A fix whose window ended before its changes were made makes none.
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    let fix = f
        .fix(
            "Approved",
            "Pending",
            Utc::now() - Duration::minutes(1),
            vec![f.call(1, "restart_deployment", json!({"name": "web"}), "Proposed")],
        )
        .await?;
    run_approved_plan(&f.services, fix).await;
    assert!(f.calls_sent().is_empty());
    let plan = f.column(fix, "mcpToolCallPlan").await?;
    assert_eq!(plan["calls"][0]["status"], json!("Skipped"));
    assert_eq!(
        plan["calls"][0]["errorMessage"],
        json!("Skipped: this fix was settled (verified, failed, or actioned by a person) before the change was made.")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_that_did_not_help_leaves_nothing_undone_and_calls_no_undo_tool() -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    // Even if legacy compensatingAction JSON is present on the server row, MCP tools have no
    // automatic undo and verification must not call any undo tool.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $2 WHERE "_id" = $1"#)
        .bind(f.server)
        .bind(json!([
            {
                "name": "restart_deployment",
                "compensatingAction": {
                    "undoToolName": "restart_deployment",
                    "parameterMappings": { "name": "input.name" },
                },
            },
            { "name": "list_namespaces" },
        ]))
        .execute(&f.pool)
        .await?;
    let fix = f
        .fix(
            "Approved",
            "Pending",
            Utc::now() + Duration::minutes(15),
            vec![
                f.call(1, "restart_deployment", json!({"name": "web"}), "Succeeded"),
                f.call(2, "list_namespaces", json!({}), "Failed"),
            ],
        )
        .await?;
    verify_remediations(&f.services, Utc::now(), &|| true).await?;

    assert!(f.calls_sent().is_empty());
    assert_eq!(f.column(fix, "verificationStatus").await?, json!("Failed"));
    assert_eq!(
        f.column(fix, "verificationNote").await?,
        json!("The fix through MCP servers did not complete — a change failed. Nothing was undone: review the changes that were made.")
    );
    assert!(f.column(fix, "mcpToolCallPlan").await?["compensatingRollback"].is_null());
    Ok(())
}
