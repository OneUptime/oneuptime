//! A question about a cluster (#18148): what its agent printed is read to its end, an agent that
//! does not answer is asked once, and the activity says what came of each command, never what
//! it printed.

use super::*;
use crate::cluster_behind_a_runner::{cluster_with_a_runner, sent_to};
use crate::commands_of_a_run::{ai_service, cluster, play_agents, prints, Does, PODS};
use ou_model_hooks::resource_ai_access::cluster_steps;

/// The fixture of the chat.
async fn chat(pool: PgPool) -> Result<Fixture, Failure> {
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let model = ScriptedProjectLlm::new(Vec::new());
    fixture_of(pool, model, None, true, Some(telemetry)).await
}

/// The chat with a cluster `prod` in its project, its agent playing `does`, and the run of a
/// question on the cluster's page.
async fn asked_about_a_cluster(
    pool: PgPool,
    does: &[(&str, Does)],
    script: impl FnOnce(Uuid) -> Vec<Reply>,
) -> Result<(Fixture, Uuid), Failure> {
    let f = chat(pool).await?;
    let prod = cluster(&f.pool, f.project, "prod").await?;
    play_agents(&f.pool, does).await?;
    let run = ask_on_its_page(&f, prod, script(prod)).await?;
    Ok((f, run))
}

/// The run of a question on the page of the cluster `prod`, which the model answers with
/// `script`.
async fn ask_on_its_page(f: &Fixture, prod: Uuid, script: Vec<Reply>) -> Result<Uuid, Failure> {
    f.llm.script.lock().extend(script);
    let asked = f
        .ask(json!({
            "content": "Which pods of this cluster fail?",
            "pageContext": {
                "type": "Resource",
                "resourceType": "KubernetesCluster",
                "entityId": prod,
                "entityTitle": "prod"
            },
            "permissionMode": "ReadOnly"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    Ok(asked.run)
}

fn kubectl(cluster: Uuid, command: &str) -> Reply {
    let arguments = json!({ "clusterId": cluster, "command": command, "rationale": "To see" });
    Reply::Call("run_kubectl", arguments.to_string().leak())
}

/// The activity of `run`, as it is stored.
async fn activity(pool: &PgPool, run: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT string_agg(to_jsonb(e)::text, E'\n' ORDER BY sequence) FROM "AIRunEvent" e
            WHERE "aiRunId" = $1"#,
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_output_is_read_to_its_end_in_a_conversation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listing = "checkout  1/1  Running  0  90d\n".repeat(3_000);
    let whole = format!("{listing}payments  0/1  CrashLoopBackOff  12  90d");
    let (f, run) = asked_about_a_cluster(pool, &[("%", Does::Run(0, whole))], |prod| {
        vec![
            kubectl(prod, "kubectl get pods -A"),
            Reply::Call("read_tool_output", r#"{"outputId":"out-1","offset":-60}"#),
            Reply::Answer("payments crashes [C2]."),
        ]
    })
    .await?;

    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let offered: Vec<&str> = calls[0]
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(offered.contains(&"read_tool_output"), "{offered:?}");
    assert!(calls[0].messages[0]
        .content
        .contains("Never say something was not in an output you did not fully read."));
    let first = told_for(&f.llm, "call-run_kubectl");
    assert!(
        first.contains("read_tool_output with outputId=\"out-1\" and offset=40000")
            && !first.contains("CrashLoopBackOff"),
        "{first}"
    );
    let end = told_for(&f.llm, "call-read_tool_output");
    assert!(
        end.contains("payments  0/1  CrashLoopBackOff  12  90d")
            && end.contains("[End of output.]"),
        "{end}"
    );
    let activity = activity(&f.pool, run).await?;
    assert!(
        activity.contains("kubectl get pods -A") && !activity.contains("CrashLoopBackOff"),
        "{activity}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_does_not_answer_is_asked_once_in_a_conversation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (f, run) = asked_about_a_cluster(pool, &[("%", Does::Nothing)], |prod| {
        vec![
            kubectl(prod, "kubectl get pods -n shop"),
            kubectl(prod, "kubectl get events -n shop"),
            Reply::Answer("The agent of the cluster did not respond."),
        ]
    })
    .await?;
    let sent: Vec<String> = sqlx::query_scalar(r#"SELECT script FROM "RunnerJob""#)
        .fetch_all(&f.pool)
        .await?;
    assert_eq!(sent, ["kubectl get pods -n shop"]);
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT "resultSummary" ->> 'errorMessage' FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed' ORDER BY sequence"#,
    )
    .bind(run)
    .fetch_all(&f.pool)
    .await?;
    let on = "No command was run on cluster \"prod\": its Kubernetes AI agent did not pick up";
    assert_eq!(
        said,
        [
            format!("{on} the command in time."),
            format!("{on} an earlier command, so it was unreachable for the rest of this investigation."),
        ]
    );
    Ok(())
}

/// A cluster whose Kubernetes agent was installed by an older chart has a Runner in it, and no
/// Kubernetes AI agent (#18365).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cluster_with_only_a_runner_in_it_is_read_through_that_in_a_conversation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = chat(pool).await?;
    let (prod, runner) = cluster_with_a_runner(&f.pool, f.project).await?;
    play_agents(&f.pool, &[("%", prints(PODS))]).await?;
    let script = vec![
        Reply::Call("list_command_targets", "{}"),
        kubectl(prod, "kubectl get pods -n shop"),
        Reply::Answer("checkout restarts [C2]."),
    ];
    ask_on_its_page(&f, prod, script).await?;

    let targets = told_for(&f.llm, "call-list_command_targets");
    assert!(
        targets.contains(&prod.to_string()) && targets.contains("kubernetes-agent/prod"),
        "{targets}"
    );
    let pods = told_for(&f.llm, "call-run_kubectl");
    assert!(pods.contains(PODS), "{pods}");
    assert_eq!(sent_to(&f.pool).await?, [(Some(runner), None)]);
    Ok(())
}

/// Nothing reads a cluster without an agent, and OneUptime AI can say how to install it (#20485).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_about_a_cluster_without_an_agent_is_told_how_to_install_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = chat(pool).await?;
    let prod = cluster(&f.pool, f.project, "prod").await?;
    sqlx::query(r#"DELETE FROM "KubernetesAiAgent""#)
        .execute(&f.pool)
        .await?;
    let script = vec![Reply::Answer("Its Kubernetes AI agent is not connected.")];
    ask_on_its_page(&f, prod, script).await?;

    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let told = &calls[0].messages[0].content;
    let step = cluster_steps::install_the_agent(cluster_steps::running_version());
    let line = format!("- Cluster \"prod\": The Kubernetes AI agent is not connected. {step}");
    assert!(told.contains(&line), "{told}");
    for command in [
        "helm upgrade kubernetes-agent oneuptime/kubernetes-agent",
        "kubectl logs -n <namespace> -l component=ai-agent --tail=100",
    ] {
        assert!(step.contains(command), "{step}");
    }
    Ok(())
}

/// `run_infrastructure_command` without `resourceType` resolves the resource's kind from its
/// `ResourceAiAgent` row, enforces the caller's RBAC on that table, and rejects other projects'
/// or soft-deleted agents.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_infrastructure_command_resolves_resource_type_from_its_agent_and_enforces_rbac(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = chat(pool).await?;
    ai_service(&f.pool, f.project).await?;

    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled")
           VALUES ($1, 1, $2, 'app-docker-01', 'app-docker-01', 'app-docker-01', TRUE)"#,
    )
    .bind(host_id)
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent"
               (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, 'DockerHost', $2, 'app-docker-01', 'connected', now(), $3)"#,
    )
    .bind(f.project)
    .bind(host_id)
    .bind(json!({ "resourceType": "DockerHost", "resourceIdentifier": "app-docker-01" }))
    .execute(&f.pool)
    .await?;

    // Cross-project host and agent that must never be resolved from f.project.
    let other_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled")
           VALUES ($1, 1, $2, 'other-docker', 'other-docker', 'other-docker', TRUE)"#,
    )
    .bind(other_host_id)
    .bind(f.other_project)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent"
               (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, 'DockerHost', $2, 'other-docker', 'connected', now(), $3)"#,
    )
    .bind(f.other_project)
    .bind(other_host_id)
    .bind(json!({ "resourceType": "DockerHost", "resourceIdentifier": "other-docker" }))
    .execute(&f.pool)
    .await?;

    play_agents(
        &f.pool,
        &[("%", prints("CONTAINER ID   STATUS\nweb-1   Up"))],
    )
    .await?;

    // Omit resourceType so tool_run_infrastructure_command calls kind_its_agent_serves().
    let own_call: &'static str = json!({
        "resourceId": host_id,
        "command": "docker ps",
        "rationale": "List running containers"
    })
    .to_string()
    .leak();
    let other_call: &'static str = json!({
        "resourceId": other_host_id,
        "command": "docker ps",
        "rationale": "Cross-tenant attempt"
    })
    .to_string()
    .leak();

    f.llm.script.lock().extend([
        Reply::Call("run_infrastructure_command", own_call),
        Reply::Call("run_infrastructure_command", other_call),
        Reply::Answer("web-1 is up [C1]."),
    ]);
    let asked = f
        .ask(json!({
            "content": "What containers are running on app-docker-01?",
            "pageContext": {
                "type": "Resource",
                "resourceType": "DockerHost",
                "entityId": host_id,
                "entityTitle": "app-docker-01"
            },
            "permissionMode": "ReadOnly"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let own_result = told_for(&f.llm, "call-run_infrastructure_command");
    assert!(own_result.contains("web-1   Up"), "{own_result}");
    let other_result = told_for(&f.llm, "call-run_infrastructure_command-2");
    assert!(!other_result.contains("web-1   Up"), "{other_result}");
    assert!(
        other_result.contains("resourceId is not one of the resources OneUptime AI may inspect")
            || other_result
                .contains("Infrastructure resource not found or you do not have access to it."),
        "{other_result}"
    );

    // A user blocked from reading DockerHosts cannot run commands on app-docker-01.
    let limited_user = seed_user(&f.pool).await?;
    f.resolver.set_user_tenant_permissions(
        limited_user.to_string(),
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadDockerHost"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    f.llm.script.lock().extend([
        Reply::Call("run_infrastructure_command", own_call),
        Reply::Answer("No access."),
    ]);
    let (status, reply) = f
        .post_as(
            limited_user,
            f.project,
            "send-message",
            json!({
                "content": "Run docker ps on app-docker-01",
                "pageContext": {
                    "type": "Resource",
                    "resourceType": "DockerHost",
                    "entityId": host_id,
                    "entityTitle": "app-docker-01"
                },
                "permissionMode": "ReadOnly"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let limited_run = Uuid::parse_str(reply["aiRunId"].as_str().ok_or("no run")?)?;
    assert_eq!(f.finished(limited_run).await?, "Completed");
    let denied = f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .and_then(|call| call.messages.last())
        .map(|msg| msg.content.clone())
        .unwrap_or_default();
    assert!(!denied.contains("web-1   Up"), "{denied}");
    assert!(
        denied.contains("is not available in this conversation")
            || denied.contains("Permission denied")
            || denied.contains("does not have permission")
            || denied.contains("not found or you do not have access"),
        "{denied}"
    );
    Ok(())
}
