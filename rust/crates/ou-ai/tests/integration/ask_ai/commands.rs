//! A question about a cluster (#18148): what its agent printed is read to its end, an agent that
//! does not answer is asked once, and the activity says what came of each command, never what
//! it printed.

use super::*;
use crate::commands_of_a_run::{cluster, play_agents, Does};

/// The fixture of the chat with a cluster `prod` in its project, its agent playing `does`.
async fn asked_about_a_cluster(
    pool: PgPool,
    does: &[(&str, Does)],
    script: impl FnOnce(Uuid) -> Vec<Reply>,
) -> Result<(Fixture, Uuid), Failure> {
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let f = fixture_reading(pool, ScriptedProjectLlm::new(Vec::new()), telemetry).await?;
    let prod = cluster(&f.pool, f.project, "prod").await?;
    play_agents(&f.pool, does).await?;
    f.llm.script.lock().extend(script(prod));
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
    Ok((f, asked.run))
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
