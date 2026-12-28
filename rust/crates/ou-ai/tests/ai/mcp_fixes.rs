//! A fix of changes through the project's MCP servers: made once a person approved it, and undone
//! by the undo tool its server names when it did not help (Node's
//! `McpRemediationRunner.executeApprovedCalls` and `executeCompensatingRollback`, #14877),
//! against the fake MCP server on this machine and PostgreSQL. What is checked is what was sent
//! to the server, what the fix keeps of it, and what its incident's feed says.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_ai::store::memory::InMemoryProject;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::{encryption_secret, Backing, Stores, TestResult, PROJECT};
use crate::external_mcp_client::{fake_mcp, settings_reaching_loopback, Answers, FakeMcp, TOKEN};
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
    let services =
        RemediationServices::new(pool.clone(), db, Arc::new(NotPortedWorkspaceMessaging))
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

    /// The server's row says its tool `restart_deployment` is undone as `binding` says.
    async fn undo_with(&self, binding: Value) -> TestResult {
        sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $2 WHERE "_id" = $1"#)
            .bind(self.server)
            .bind(json!([
                { "name": "restart_deployment", "compensatingAction": binding },
                { "name": "list_namespaces" },
            ]))
            .execute(&self.pool)
            .await?;
        Ok(())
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
async fn a_fix_that_did_not_help_is_undone_by_its_servers_undo_tool_once() -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    f.undo_with(json!({
        "undoToolName": "restart_deployment",
        "parameterMappings": { "name": "input.name" },
    }))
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

    // The change that was made is undone; the one that failed is not.
    assert_eq!(
        f.calls_sent(),
        [("restart_deployment".to_string(), json!({"name": "web"}))]
    );
    assert_eq!(f.column(fix, "verificationStatus").await?, json!("Failed"));
    let rollback = f.column(fix, "mcpToolCallPlan").await?["compensatingRollback"].clone();
    assert_eq!(rollback["status"], json!("Succeeded"));
    assert_eq!(rollback["outcome"], json!("Succeeded"));
    assert_eq!(rollback["steps"][0]["status"], json!("Succeeded"));
    assert_eq!(rollback["steps"][0]["forwardSequence"], json!(1));
    assert_eq!(
        rollback["steps"][0]["undoArguments"],
        json!({"name": "web"})
    );
    let answer = rollback["steps"][0]["resultText"]
        .as_str()
        .unwrap_or_default();
    assert!(!answer.contains(TOKEN), "{answer}");
    assert_eq!(
        rollback["skippedCalls"][0]["reason"],
        json!("Forward call status was Failed; only succeeded calls are rolled back.")
    );
    let summary =
        "Compensating rollback succeeded: 1 of 1 MCP undo call completed in reverse order.";
    assert_eq!(
        f.column(fix, "verificationNote").await?,
        json!(format!(
            "The fix through MCP servers did not complete — a change failed. {summary}"
        ))
    );
    let feed = f.feed().await?;
    assert!(
        feed.iter().any(|entry| entry
            == &format!("↩️ **Auto-remediation MCP rollback succeeded** — {summary}\n- Step 1 (undoing #1 `restart_deployment`): `restart_deployment` on \"kagent\" — **Succeeded**")),
        "{feed:?}"
    );

    // Undone once: a second tick sends nothing more.
    verify_remediations(&f.services, Utc::now(), &|| true).await?;
    assert_eq!(f.calls_sent().len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_tool_that_changed_since_its_binding_is_never_called() -> TestResult {
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    f.undo_with(json!({
        "undoToolName": "restart_deployment",
        "parameterMappings": { "name": "input.name" },
        "undoToolFingerprint": "0".repeat(64),
    }))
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
    let rollback = f.column(fix, "mcpToolCallPlan").await?["compensatingRollback"].clone();
    assert_eq!(rollback["outcome"], json!("Failed"));
    assert_eq!(rollback["steps"][0]["status"], json!("Failed"));
    assert_eq!(
        rollback["steps"][0]["errorMessage"],
        json!("Refused undo call \"restart_deployment\" on MCP server \"kagent\": the tool definition fingerprint changed since configuration (possible rug-pull).")
    );
    assert!(f
        .feed()
        .await?
        .iter()
        .any(|entry| entry.starts_with("⚠️ **Auto-remediation MCP rollback failed** — Compensating rollback failed: 0 of 1 MCP undo call succeeded.")));

    // A binding that cannot be resolved sends nothing either, and says why.
    let Some(f) = fixture().await? else {
        return Ok(());
    };
    f.undo_with(json!({
        "undoToolName": "restart_deployment",
        "parameterMappings": { "name": "result.previousName" },
    }))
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
    let rollback = f.column(fix, "mcpToolCallPlan").await?["compensatingRollback"].clone();
    assert_eq!(
        rollback["steps"][0]["errorMessage"],
        json!("Undo argument \"name\" could not be resolved from \"result.previousName\" (forward tool result is not a JSON object).")
    );
    Ok(())
}
