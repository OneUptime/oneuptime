//! A fix through the project's MCP servers that OneUptime AI works out (Node's
//! `McpRemediationRunner.executeRun`, and the rule engine's `startRuleMcpFix`,
//! `startDefaultMcpFix` and `startFollowUpMcpRemediation`, #14877): the rules make the fix and
//! queue its run, the run is worked as the queue's worker does with a model that answers as
//! scripted, against an MCP server on this machine. What is checked is what was sent to the
//! server, what the fix keeps, and what the incident's feed says.

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::evaluate_rules_for_incident;
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::command_rounds::seed_second_incident;
use crate::plan::{reasons, Answer, ScriptedModel};
use crate::support::{TestResult, World};

/// An MCP server on this machine, "kagent": a tool that only reads and one that may change
/// something. It answers a call with what it was called with, and keeps what it was sent.
pub(crate) struct FakeServer {
    url: String,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl FakeServer {
    pub(crate) async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let app = Router::new().fallback(move |request: Request| {
            let kept = Arc::clone(&kept);
            async move { answer(&kept, request).await }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { url, seen })
    }

    /// The tools it was called with, in order: each name and its arguments.
    fn calls(&self) -> Vec<(String, Value)> {
        self.seen
            .lock()
            .iter()
            .filter(|rpc| rpc["method"] == "tools/call")
            .map(|rpc| {
                (
                    rpc["params"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    rpc["params"]["arguments"].clone(),
                )
            })
            .collect()
    }
}

async fn answer(seen: &Mutex<Vec<Value>>, request: Request) -> Response {
    let reply = |status: u16, body: String| {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .header("mcp-session-id", "session-1")
            .body(Body::from(body))
            .unwrap_or_else(|_| Response::new(Body::empty()))
    };
    if request.method() != Method::POST {
        return reply(200, String::new());
    }
    let bytes = axum::body::to_bytes(request.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let rpc: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    seen.lock().push(rpc.clone());
    let (Some(id), Some(method)) = (rpc.get("id"), rpc["method"].as_str()) else {
        // A notification.
        return reply(202, String::new());
    };
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "kagent", "version": "0.7.1"},
        }),
        "tools/list" => json!({"tools": [
            {
                "name": "get_pod_logs",
                "description": "Read a pod's logs.",
                "inputSchema": {"type": "object", "properties": {"pod": {"type": "string"}}},
                "annotations": {"readOnlyHint": true},
            },
            {
                "name": "restart_deployment",
                "description": "Restart a deployment.",
                "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}},
                "annotations": {"destructiveHint": true},
            },
        ]}),
        "tools/call" => json!({"content": [{
            "type": "text",
            "text": format!(
                "{} was called with {}",
                rpc["params"]["name"].as_str().unwrap_or(""),
                rpc["params"]["arguments"]
            ),
        }]}),
        _ => {
            let error = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}});
            return reply(200, error.to_string());
        }
    };
    reply(
        200,
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    )
}

impl World {
    /// The fake server, as one of the project's MCP servers.
    pub(crate) async fn mcp_server(&self, fake: &FakeServer) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "authType", "isEnabled")
               VALUES (1, $1, 'kagent', $2, 'None', TRUE) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(&fake.url)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the project's MCP servers are reached with: this machine only.
    pub(crate) fn mcp_access(&self) -> ExternalMcpAccess {
        let mut settings = ExternalMcpSettings {
            app_version: Some("18.8.0".to_string()),
            ..ExternalMcpSettings::default()
        };
        settings.egress.allowlist =
            vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)];
        settings.timeouts.connect_ms = 5_000;
        settings.timeouts.list_ms = 5_000;
        ExternalMcpAccess {
            store: Arc::new(PgExternalMcpServerStore::new(
                self.pool.clone(),
                Arc::clone(&self.services.db),
                "auto-remediation-tests",
                None,
            )),
            settings,
        }
    }

    /// An AI rule of incidents that leaves the fix to OneUptime AI, in `mode`, naming `servers`.
    pub(crate) async fn mcp_rule(&self, mode: &str, servers: &[Uuid]) -> TestResult<Uuid> {
        let rule = self.ai_rule("Incident", "Fix checkout").await?;
        sqlx::query(r#"UPDATE "AutoRemediationRule" SET "executionMode" = $2 WHERE "_id" = $1"#)
            .bind(rule)
            .bind(mode)
            .execute(&self.pool)
            .await?;
        for server in servers {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationRuleExternalMcpServer" ("autoRemediationRuleId", "externalMcpServerId")
                   VALUES ($1, $2)"#,
            )
            .bind(rule)
            .bind(server)
            .execute(&self.pool)
            .await?;
        }
        Ok(rule)
    }

    /// The fix `id` as stored, and the run it names.
    async fn mcp_fix(&self, id: Uuid) -> TestResult<(Value, Uuid)> {
        let fix: Value = sqlx::query_scalar(
            r#"SELECT to_jsonb(s) FROM "AutoRemediationSuggestion" s WHERE s."_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        let run = fix["aiRunId"]
            .as_str()
            .map(Uuid::parse_str)
            .transpose()?
            .ok_or("the fix names no run")?;
        Ok((fix, run))
    }

    /// The run `id`'s type and status.
    async fn run_kind(&self, id: Uuid) -> TestResult<(String, String)> {
        Ok(
            sqlx::query_as(r#"SELECT "runType", status FROM "AIRun" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// What the incident's feed says of its fixes, in order.
    async fn fix_feed(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1
                AND "incidentFeedEventType" = 'AutoRemediation' ORDER BY "createdAt""#,
        )
        .bind(self.incident_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A call of the server's tool `tool`.
fn calls(tool: &str, arguments: Value) -> Answer {
    Answer::Tool(
        "call_mcp_tool",
        json!({"server": "kagent", "tool": tool, "arguments": arguments}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_that_asks_first_records_its_change_for_approval_and_sends_nothing_that_changes(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    world.mcp_server(&fake).await?;
    world.llm_provider().await?;
    // It fixes without asking, but names no server: every change is proposed.
    world.mcp_rule("FullAuto", &[]).await?;

    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert!(
        reasons(&made.entries).contains(&"RuleAiFixingThroughMcpServers"),
        "{:?}",
        made.entries
    );
    let fix = world.only_fix().await?;
    let (stored, run) = world.mcp_fix(fix).await?;
    assert_eq!(
        (
            &stored["status"],
            &stored["suggestionType"],
            &stored["executionMode"]
        ),
        (
            &json!("Planning"),
            &json!("McpToolCalls"),
            &json!("Suggest")
        )
    );
    assert_eq!(
        world.run_kind(run).await?,
        ("RemediationExecution".to_string(), "Queued".to_string())
    );

    let model = ScriptedModel::answering(vec![
        Answer::Tool("list_mcp_tools", json!({})),
        calls("get_pod_logs", json!({"pod": "web-1"})),
        calls("restart_deployment", json!({"name": "web", "force": true})),
        Answer::Text("**Summary** — The web deployment is wedged; restart it.\n\n**Proposed changes** — Restart web.".to_string()),
    ]);
    world
        .work_reaching(run, &model, Some(world.mcp_access()))
        .await?;

    // The read was sent; the change was not, and the tool was told so.
    assert_eq!(
        fake.calls(),
        [("get_pod_logs".to_string(), json!({"pod": "web-1"}))]
    );
    assert!(model.tool_answers().iter().any(|answer| answer.contains(
        "Recorded for approval as change 1: restart_deployment on kagent runs only when a person approves this fix with one click. Nothing was sent."
    )));
    let (system, question) = model.first_prompt();
    assert!(system.contains("NOTHING you propose runs until a person approves it."));
    assert!(system.contains("A tool marked [may change something] makes the fix"));
    assert!(question.starts_with("A new signal has been declared. Diagnose it and propose the fix through the MCP servers for a person's approval."));
    assert!(question.contains("This fix asks first"));
    // `call_mcp_tool` is offered as the fix's own, for any of the servers' tools.
    assert!(model
        .offered_tools()
        .iter()
        .any(|(name, description)| name == "call_mcp_tool"
            && description.starts_with(
                "Call one tool of one of the project's external MCP servers (kagent)."
            )));

    let (stored, _) = world.mcp_fix(fix).await?;
    assert_eq!(stored["status"], json!("Suggested"));
    let calls = &stored["mcpToolCallPlan"]["calls"];
    assert_eq!(calls.as_array().map(Vec::len), Some(1));
    assert_eq!(
        (
            &calls[0]["sequence"],
            &calls[0]["toolName"],
            &calls[0]["status"]
        ),
        (&json!(1), &json!("restart_deployment"), &json!("Proposed"))
    );
    // Only the arguments the tool takes are kept.
    assert_eq!(calls[0]["arguments"], json!({"name": "web"}));
    assert_eq!(calls[0]["serverNameSnapshot"], json!("kagent"));
    assert!(stored["rationaleMarkdown"]
        .as_str()
        .unwrap_or_default()
        .contains("The web deployment is wedged"));
    assert_eq!(
        world.fix_feed().await?,
        ["⚡ **OneUptime AI proposes a fix through MCP server \"kagent\"** (1 change). Review it on the Remediation card: nothing changes until someone approves it."]
    );
    assert_eq!(world.run_state(run).await?.0, "Completed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_that_fixes_without_asking_through_the_servers_it_names_has_the_change_made(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    world.llm_provider().await?;
    world.mcp_rule("FullAuto", &[server]).await?;

    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.only_fix().await?;
    let (stored, run) = world.mcp_fix(fix).await?;
    assert_eq!(stored["executionMode"], json!("FullAuto"));

    let model = ScriptedModel::answering(vec![
        calls("restart_deployment", json!({"name": "web"})),
        Answer::Text(
            "**Summary** — Restarted web.\n\n**Changes made** — Restarted web.".to_string(),
        ),
    ]);
    world
        .work_reaching(run, &model, Some(world.mcp_access()))
        .await?;

    assert_eq!(
        fake.calls(),
        [("restart_deployment".to_string(), json!({"name": "web"}))]
    );
    let (system, _) = model.first_prompt();
    assert!(system.contains("a tool marked [may change something] runs right away"));
    let (stored, _) = world.mcp_fix(fix).await?;
    assert_eq!(
        (&stored["status"], &stored["verificationStatus"]),
        (&json!("AutoExecuted"), &json!("Pending"))
    );
    assert!(stored["verificationDeadlineAt"].is_string());
    let call = &stored["mcpToolCallPlan"]["calls"][0];
    assert_eq!(
        (&call["status"], &call["wasMadeWithoutAsking"]),
        (&json!("Succeeded"), &json!(true))
    );
    assert!(call["startedAt"].is_string() && call["completedAt"].is_string());
    assert_eq!(
        call["resultText"],
        json!("restart_deployment was called with {\"name\":\"web\"}")
    );
    assert_eq!(
        world.fix_feed().await?,
        ["⚡ **OneUptime AI fixed this through MCP server \"kagent\" without asking** (1 change). Verification is watching the monitors for recovery."]
    );
    Ok(())
}

/// Of incidents that come at the same moment, a rule makes the changes of the first three on its
/// own and proposes those of the later ones, whichever fix is worked out first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rules_fixes_under_way_count_towards_its_hourly_limit() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    world.llm_provider().await?;
    world.mcp_rule("FullAuto", &[server]).await?;
    let mut fixes = Vec::new();
    for number in 1..=5 {
        let incident = seed_second_incident(&world, &format!("Web {number} is down")).await?;
        let made = evaluate_rules_for_incident(&world.pool, world.project_id, incident).await?;
        fixes.extend(made.suggestion_ids);
    }
    let [first, _, third, fourth, fifth] = fixes[..] else {
        return Err(format!("one fix for each incident: {fixes:?}").into());
    };
    for (number, fix, ends) in [
        (5, fifth, "Suggested"),
        (3, third, "AutoExecuted"),
        (4, fourth, "Suggested"),
        (1, first, "AutoExecuted"),
    ] {
        let (_, run) = world.mcp_fix(fix).await?;
        let model = ScriptedModel::answering(vec![
            calls("restart_deployment", json!({"name": "web"})),
            Answer::Text("**Summary** — Web is wedged.".to_string()),
        ]);
        world
            .work_reaching(run, &model, Some(world.mcp_access()))
            .await?;
        let (stored, _) = world.mcp_fix(fix).await?;
        assert_eq!(stored["status"], json!(ends), "fix {number}");
    }
    assert_eq!(fake.calls().len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_fix_may_do_is_read_again_when_its_run_starts() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    world.llm_provider().await?;
    let rule = world.mcp_rule("FullAuto", &[server]).await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.only_fix().await?;
    let (_, run) = world.mcp_fix(fix).await?;

    // The project now asks two people to approve a riskier fix: the change is proposed.
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    let model = ScriptedModel::answering(vec![
        calls("restart_deployment", json!({"name": "web"})),
        Answer::Text("**Summary** — Restart web.".to_string()),
    ]);
    world
        .work_reaching(run, &model, Some(world.mcp_access()))
        .await?;
    assert!(fake.calls().is_empty());
    let (stored, _) = world.mcp_fix(fix).await?;
    assert_eq!(stored["status"], json!("Suggested"));
    assert_eq!(
        stored["mcpToolCallPlan"]["calls"][0]["status"],
        json!("Proposed")
    );

    // A rule turned off before its fix's run changes nothing, and no model is asked.
    sqlx::query(r#"DELETE FROM "AutoRemediationSuggestion""#)
        .execute(&world.pool)
        .await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.only_fix().await?;
    let (_, run) = world.mcp_fix(fix).await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&world.pool)
        .await?;
    let model = ScriptedModel::answering(Vec::new());
    world
        .work_reaching(run, &model, Some(world.mcp_access()))
        .await?;
    assert_eq!(model.times_asked(), 0);
    let (stored, _) = world.mcp_fix(fix).await?;
    assert_eq!(
        (&stored["status"], &stored["rationaleMarkdown"]),
        (
            &json!("NoneApplicable"),
            &json!("The rule behind this fix was turned off before OneUptime AI could work on it, so it changed nothing.")
        )
    );
    assert_eq!(world.run_state(run).await?.0, "Completed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_rule_set_up_a_new_incident_gets_a_fix_through_the_servers_that_asks_first(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    world.llm_provider().await?;

    // A server whose tools all only read gives OneUptime AI nothing to fix with.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $2 WHERE "_id" = $1"#)
        .bind(server)
        .bind(json!([{"name": "get_pod_logs", "readsOnly": true}]))
        .execute(&world.pool)
        .await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(
        reasons(&made.entries),
        ["ClusterNoneLinked", "ResourceNoneLinked"]
    );

    // Its tools never read: the fix reads them, and may find one that changes something.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = NULL WHERE "_id" = $1"#)
        .bind(server)
        .execute(&world.pool)
        .await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(
        reasons(&made.entries),
        [
            "ClusterNoneLinked",
            "ResourceNoneLinked",
            "AiFixingThroughMcpServers"
        ]
    );
    let (stored, run) = world.mcp_fix(world.only_fix().await?).await?;
    assert_eq!(
        (
            &stored["ruleNameSnapshot"],
            &stored["executionMode"],
            &stored["autoRemediationRuleId"]
        ),
        (&json!("OneUptime AI"), &json!("Suggest"), &Value::Null)
    );
    assert_eq!(world.run_kind(run).await?.0, "RemediationExecution");

    // One such fix per incident.
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert!(!reasons(&made.entries).contains(&"AiFixingThroughMcpServers"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_through_the_servers_that_did_not_help_is_tried_again_once_proposing_what_it_finds(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    let rule = world.mcp_rule("FullAuto", &[server]).await?;
    let services = world
        .services
        .clone()
        .with_external_mcp(Some(world.mcp_access()));
    let failed_fix = || async {
        let call = |tool: &str, status: &str| {
            json!({"sequence": 1, "serverId": server.to_string(), "serverNameSnapshot": "kagent",
                   "toolName": tool, "arguments": {"name": "web"}, "status": status})
        };
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "autoRemediationRuleId", status, "executionMode", "suggestionType",
                   "ruleNameSnapshot", "mcpToolCallPlan", "verificationStatus",
                   "verificationDeadlineAt")
               VALUES (1, $1, $2, $3, 'AutoExecuted', 'FullAuto', 'McpToolCalls', 'Fix checkout',
                       $4, 'Pending', $5)"#,
        )
        .bind(world.project_id)
        .bind(world.incident_id)
        .bind(rule)
        .bind(json!({"calls": [call("restart_deployment", "Succeeded"), call("scale_deployment", "Failed")]}))
        .bind(Utc::now() + Duration::minutes(10))
        .execute(&world.pool)
        .await
    };
    failed_fix().await?;
    verify_remediations(&services, Utc::now(), &|| true).await?;

    // Its verification failed, nothing could be undone, and OneUptime AI tries again - asking.
    let fixes: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT status, "executionMode", COALESCE("verificationStatus", '') FROM "AutoRemediationSuggestion"
            WHERE "incidentId" = $1 ORDER BY "createdAt""#,
    )
    .bind(world.incident_id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(
        fixes,
        [
            (
                "AutoExecuted".to_string(),
                "FullAuto".to_string(),
                "Failed".to_string()
            ),
            ("Planning".to_string(), "Suggest".to_string(), String::new()),
        ]
    );
    let follow_up: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AutoRemediationSuggestion" WHERE "incidentId" = $1 AND status = 'Planning'"#,
    )
    .bind(world.incident_id)
    .fetch_one(&world.pool)
    .await?;
    let (stored, run) = world.mcp_fix(follow_up).await?;
    assert_eq!(
        (&stored["suggestionType"], &stored["autoRemediationRuleId"]),
        (&json!("McpToolCalls"), &json!(rule.to_string()))
    );
    assert_eq!(
        world.run_kind(run).await?,
        ("RemediationExecution".to_string(), "Queued".to_string())
    );

    // Two fixes through MCP servers are all an incident gets: a third failure starts none.
    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET status = 'Dismissed' WHERE "_id" = $1"#)
        .bind(follow_up)
        .execute(&world.pool)
        .await?;
    failed_fix().await?;
    verify_remediations(&services, Utc::now(), &|| true).await?;
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion" WHERE "incidentId" = $1"#,
    )
    .bind(world.incident_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(count, 3);
    Ok(())
}
