//! The commands OneUptime AI ran about incidents and alerts, asked over HTTP on PostgreSQL: AI >
//! Activity and AI > Insights tell what a command ran only to those who may read that of a
//! Runner job, and a Viewer may not.

use crate::on_call_world::{run_sql, Kind, OnCallWorld, Severity, TestResult, BOB, CAT, PROJECT};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "ai-commands";

/// The kinds of record these pages are about, as their addresses name them.
const KINDS: [(Kind, &str); 2] = [(Kind::Incident, "incident"), (Kind::Alert, "alert")];

/// What the commands of the investigation ran: one keeps it in its payload, one in its script.
const RAN: [&str; 2] = ["kubectl get pods -n shop", "systemctl restart checkout"];

/// What a command of Bob's chat about the same record ran.
const RAN_FOR_BOB: &str = "kubectl describe node worker-1";

/// What the server answers Cat, whose role is `permissions`, about the incidents or the alerts.
async fn ask(w: &OnCallWorld, permissions: &[&str], slug: &str, page: &str) -> TestResult<Value> {
    let members = InMemoryAuthResolver::new(SECRET);
    members.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    members.set_user_global_permissions(
        CAT.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let permissions = permissions.iter().map(|name| UserPermission::allow(*name));
    members.set_user_tenant_permissions(
        CAT.to_string(),
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions.collect(),
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = members.sign_user_jwt(&UserSessionClaims {
        user_id: CAT.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let state = IncidentsDomainState::new(
        Arc::new(members),
        Arc::new(PgIncidentsStore::new(w.pool.clone())),
        Arc::clone(&w.store),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::clone(&w.live) as Arc<dyn NotificationDispatcher>,
        SECRET,
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&w.service));
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/ai-activity/{slug}/{page}"))
        .header(HEADER_PROJECT_ID, PROJECT.to_string())
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from("{}"))?;
    let answer = build_router(state).oneshot(request).await?;
    let status = answer.status();
    let body = to_bytes(answer.into_body(), usize::MAX).await?;
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

/// OneUptime AI's run of `run_type` about `record`, which `asker` asked for, with `commands` that
/// failed, each the payload and the script of its Runner job. A call of an MCP server that the run
/// sent through a Runner failed as well, which is no command.
async fn failed_commands(
    w: &OnCallWorld,
    (kind, record): (Kind, Uuid),
    (run_type, asker): (&str, Option<Uuid>),
    commands: &[(Option<Value>, &str)],
) -> TestResult {
    let run = Uuid::new_v4();
    let asker = asker.map_or_else(|| "NULL".to_string(), |asker| format!("'{asker}'"));
    let mut sql = format!(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "{}", "runType", "status", "userId", "completedAt")
           VALUES ('{run}', 1, '{PROJECT}', '{record}', '{run_type}', 'Completed', {asker}, now());"#,
        kind.triggered_by(),
    );
    for (payload, script) in commands {
        let payload = payload
            .as_ref()
            .map_or_else(|| "NULL".to_string(), |payload| format!("'{payload}'"));
        sql.push_str(&format!(
            r#"INSERT INTO "RunnerJob" ("version", "projectId", "aiRunId", "origin", "stepId",
                   "stepType", "status", "payload", "script", "timeoutInMs", "claimDeadlineAt",
                   "exitCode", "errorMessage", "completedAt")
               VALUES (1, '{PROJECT}', '{run}', 'AiInvestigation', 'command', 'Bash', 'Failed',
                   {payload}, '{script}', 30000, now(), 1, 'Not allowed', now());"#
        ));
    }
    sql.push_str(&format!(
        r#"INSERT INTO "RunnerJob" ("version", "projectId", "aiRunId", "origin", "stepId",
               "stepType", "status", "payload", "script", "timeoutInMs", "claimDeadlineAt",
               "errorMessage", "completedAt")
           VALUES (1, '{PROJECT}', '{run}', 'Runbook', 'mcp-proxy-calltool-1', 'McpProxy',
               'Failed', '{{"operation": "CallTool"}}', '', 30000, now(), 'Not allowed', now());"#
    ));
    run_sql(&w.pool, sql).await
}

/// The items of `list` whose `field` is `value`.
fn those<'a>(list: &'a Value, field: &str, value: &str) -> Vec<&'a Value> {
    let items = list.as_array().into_iter().flatten();
    items.filter(|item| item[field] == value).collect()
}

/// What each of `commands` ran, in alphabetical order.
fn ran<'a>(commands: &[&'a Value]) -> Vec<&'a str> {
    let mut ran: Vec<&str> = commands
        .iter()
        .filter_map(|command| command["command"].as_str())
        .collect();
    ran.sort_unstable();
    ran
}

/// A Viewer reads that a command failed and why, and not what it ran: the Activity page says that
/// commands are hidden, and Insights lists the failed ones without it. Whoever may read what a
/// Runner job ran reads it on both. What somebody else's chat ran is theirs alone.
#[tokio::test]
async fn what_a_command_ran_is_told_to_those_who_may_read_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, slug) in KINDS {
        let about = (kind, w.open(kind, Severity::Critical, &[]).await?);
        w.settle().await;
        let investigation = [
            (Some(json!({ "displayCommand": RAN[0] })), "exit 1"),
            (None, RAN[1]),
        ];
        failed_commands(&w, about, ("Investigation", None), &investigation).await?;
        let chat = [(Some(json!({ "command": RAN_FOR_BOB })), "exit 1")];
        failed_commands(&w, about, ("Chat", Some(BOB)), &chat).await?;

        let roles: [(&[&str], &[&str]); 3] = [
            (&["Viewer"], &[]),
            (&["ProjectMember"], &RAN),
            (
                &["ReadProjectIncident", "ReadAlert", "ReadRunbookExecution"],
                &RAN,
            ),
        ];
        for (role, reads) in roles {
            let logs = ask(&w, role, slug, "logs").await?;
            let hidden = logs["hiddenKinds"].as_array().ok_or("no hiddenKinds")?;
            assert_eq!(
                hidden.contains(&json!("Command")),
                reads.is_empty(),
                "{logs}"
            );
            let commands = those(&logs["entries"], "kind", "Command");
            assert_eq!(commands.len(), reads.len(), "{logs}");
            assert_eq!(ran(&commands), reads, "{logs}");

            let insights = ask(&w, role, slug, "insights").await?;
            assert_eq!(insights["totals"]["failedCommands"], 2, "{insights}");
            let failed = those(
                &insights["failedCommandList"],
                "errorMessage",
                "Not allowed",
            );
            assert_eq!(failed.len(), 2, "{insights}");
            assert_eq!(ran(&failed), reads, "{insights}");
            for command in failed {
                assert_eq!(command["exitCode"], 1, "{insights}");
                assert_eq!(command["origin"], "AiInvestigation", "{insights}");
                assert_eq!(command["subject"]["id"], about.1.to_string(), "{insights}");
            }

            for body in [logs.to_string(), insights.to_string()] {
                assert!(!body.contains(RAN_FOR_BOB), "{body}");
                let is_told = RAN.iter().any(|ran| body.contains(ran));
                assert_eq!(is_told, !reads.is_empty(), "{body}");
            }
        }
    }
    Ok(())
}

/// A role that reads no Runner jobs is told of no failed command, and that commands are hidden.
#[tokio::test]
async fn a_role_that_reads_no_runner_jobs_is_told_of_no_command() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, slug) in KINDS {
        let about = (kind, w.open(kind, Severity::Critical, &[]).await?);
        w.settle().await;
        let command = [(None, RAN[1])];
        failed_commands(&w, about, ("Investigation", None), &command).await?;
        let role = ["ReadProjectIncident", "ReadAlert"];

        let logs = ask(&w, &role, slug, "logs").await?;
        assert_eq!(logs["hiddenKinds"], json!(["Fix", "Command"]), "{logs}");
        assert!(
            those(&logs["entries"], "kind", "Command").is_empty(),
            "{logs}"
        );
        assert_eq!(
            those(&logs["entries"], "kind", "Investigation").len(),
            1,
            "{logs}"
        );

        let insights = ask(&w, &role, slug, "insights").await?;
        assert_eq!(insights["totals"]["commands"], 1, "{insights}");
        assert_eq!(insights["totals"]["failedCommands"], 0, "{insights}");
        assert!(insights.get("failedCommandList").is_none(), "{insights}");
    }
    Ok(())
}
