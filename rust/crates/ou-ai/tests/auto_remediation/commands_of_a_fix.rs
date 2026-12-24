//! What the run of a fix reads, and what it is told of the commands it sends (#18148): it reads
//! as an investigation does, to the end of a long output, and its own change says what came of it.

use ou_ai::evaluate_rules_for_incident;
use serde_json::json;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster, FakeAgent, LOG_ENDS_WITH};
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_reads_on_its_cluster_and_is_told_what_came_of_its_change() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let posture = json!({
        "inCluster": true, "allowWrites": true, "writeNamespaces": ["shop"],
        "podNamespace": "oneuptime-agent", "allowNodeOperations": false
    });
    let (cluster_id, agent_id) = seed_cluster(&world, "prod-eu", "Automatic", posture).await?;
    link_cluster_to_incident(&world.pool, world.incident_id, cluster_id).await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix_id = world.only_fix().await?;
    let run_id = world.run_of(fix_id).await?;
    let agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetKubernetesAiAgentId",
        agent_id,
        Some("rollout restart"),
    );
    let read = "kubectl logs deployment/api -n shop";
    let restart = "kubectl rollout restart deployment/api -n shop";
    let model = ScriptedModel::answering(vec![
        Answer::Tool(
            "run_kubectl",
            json!({ "clusterId": cluster_id, "command": read, "rationale": "Its errors" }),
        ),
        Answer::Tool(
            "read_tool_output",
            json!({ "outputId": "out-1", "offset": -60 }),
        ),
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "Kubectl", "kubernetesClusterId": cluster_id, "command": restart,
                "rationale": "Clear it", "expectedEffect": "Fresh pods"
            }),
        ),
        Answer::Text("The restart failed.".to_string()),
    ]);
    world.work(run_id, &model).await?;

    let offered: Vec<String> = model
        .offered_tools()
        .into_iter()
        .map(|tool| tool.0)
        .collect();
    let is_offered = |name: &str| offered.iter().any(|tool| tool == name);
    assert!(
        is_offered("run_kubectl") && is_offered("read_tool_output"),
        "{offered:?}"
    );
    // This round has no other resource to read on.
    assert!(!is_offered("run_infrastructure_command"), "{offered:?}");
    assert!(agent.ran_scripts().contains(&read.to_string()));
    assert!(agent.ran_scripts().contains(&restart.to_string()));

    let answers = model.tool_answers();
    let stderr_at = "GET /checkout 200\n".len() * 3_000 + 1;
    assert!(
        answers[0].contains("read_tool_output with outputId=\"out-1\" and offset=40000")
            && answers[0].contains(&format!("kubectl's stderr starts at offset {stderr_at}."))
            && !answers[0].contains(LOG_ENDS_WITH),
        "{}",
        answers[0]
    );
    assert!(answers[1].contains(LOG_ENDS_WITH), "{}", answers[1]);
    // A change that ended with an error ran: that is what the round is told, and records.
    assert!(
        answers[2].contains(
            "Executed on cluster \"prod-eu\": kubectl rollout restart deployment/api -n shop"
        ) && answers[2].contains("FAILED (exit code: 1, error: simulated command failure).")
            && answers[2].contains("simulated failure"),
        "{}",
        answers[2]
    );
    let fix = world.fix(fix_id).await?;
    assert_eq!(
        fix["commandPlan"]["commands"][0]["execution"]["status"],
        json!("Failed")
    );

    // Whoever may read the fix sees the commands in its activity, never what they printed.
    let activity: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "eventType", to_jsonb(e)::text FROM "AIRunEvent" e
            WHERE "aiRunId" = $1 AND "eventType" IN ('ToolCallCompleted', 'ToolCallFailed')
            ORDER BY sequence"#,
    )
    .bind(run_id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(activity.len(), 3);
    for (kind, event) in &activity {
        assert_eq!(kind, "ToolCallCompleted", "{event}");
        for printed in ["GET /checkout", "log is gone", "simulated failure"] {
            assert!(!event.contains(printed), "{event}");
        }
    }
    Ok(())
}
