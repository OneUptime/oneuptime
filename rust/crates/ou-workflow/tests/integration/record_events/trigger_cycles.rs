//! Regression tests for #21709: recursive record-triggered workflows stop after a small
//! number of rounds and explain why in the triggering run's log.

use super::*;
use ou_db_pg::left_undone::heard;
use ou_workflow::{
    InMemoryWorkflowQueue, PgBaseModelStore, PgWorkflowStore, WorkflowEngine, WorkflowJobExecutor,
    WorkflowStatus, WorkflowStore, MAX_RECORD_TRIGGER_CHAIN_DEPTH, MAX_RECORD_TRIGGER_SELF_DEPTH,
};

async fn seed_workflow_with_graph(
    pool: &PgPool,
    project: &str,
    name: &str,
    trigger_id: &str,
    trigger_arguments: Option<Value>,
    graph: Value,
) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Workflow\" (\"_id\", version, \"projectId\", name, slug, \"isEnabled\", \
         \"isArchived\", \"triggerId\", \"triggerArguments\", graph) \
         VALUES ($1::uuid, 1, $2::uuid, $3, $4, true, false, $5, $6, $7)",
    )
    .bind(&id)
    .bind(project)
    .bind(name)
    .bind(format!("workflow-{id}"))
    .bind(trigger_id)
    .bind(trigger_arguments)
    .bind(graph)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn drain_workflow_jobs(pool: &PgPool, engine: &WorkflowEngine) -> Fallible<usize> {
    let mut processed = 0usize;
    let mut last_id = 0i64;
    let max_iterations = MAX_RECORD_TRIGGER_CHAIN_DEPTH + 10;
    while processed < max_iterations {
        let next: Option<(i64, Value)> = sqlx::query_as(
            "SELECT id, payload FROM ou_jobs WHERE queue = 'Workflow' AND id > $1 \
             ORDER BY id LIMIT 1",
        )
        .bind(last_id)
        .fetch_optional(pool)
        .await?;
        let Some((job_id, payload)) = next else {
            break;
        };
        last_id = job_id;
        let req = WorkflowJobExecutor::parse_job_payload(&payload)
            .map_err(|err| format!("parse workflow job {job_id}: {err}"))?;
        let log = engine.execute(req).await?;
        assert_eq!(
            log.workflow_status,
            WorkflowStatus::Success,
            "run {} failed unexpectedly:\n{}",
            log.id,
            log.logs
        );
        processed += 1;
    }
    Ok(processed)
}

fn build_live_engine(app: &App) -> WorkflowEngine {
    let service = Arc::new(app.service.clone());
    let wf_store = Arc::new(PgWorkflowStore::new(
        app.pool.clone(),
        Arc::clone(&service),
        ENCRYPTION_SECRET.to_string(),
        None,
    ));
    let wf_queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(wf_store as Arc<dyn WorkflowStore>, wf_queue);
    engine.model_store = Arc::new(PgBaseModelStore::new(app.pool.clone(), service));
    engine
}

/// Regression test for #21709: a workflow listening on `label-on-update` whose action writes a
/// new description to the same label stops after `MAX_RECORD_TRIGGER_SELF_DEPTH` rounds and logs
/// why in the run that made the final write.
#[tokio::test]
async fn self_triggering_label_update_workflow_stops_and_logs_why() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let label_table = find_table("Label").ok_or("Label table")?;

    let created_label = app
        .service
        .create(
            label_table,
            row(json!({
                "projectId": project,
                "name": "Loop Label",
                "color": "#ff0000",
                "description": "seed",
            })),
            &in_project(&project),
            Vec::new(),
        )
        .await?
        .record;
    let label_id = created_label["_id"]
        .as_str()
        .ok_or("label _id")?
        .to_string();

    let graph = json!({
        "nodes": [
            {
                "id": "t1",
                "data": {
                    "id": "t1",
                    "metadataId": "label-on-update",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {
                        "select": "{\"description\": true}"
                    }
                }
            },
            {
                "id": "u1",
                "data": {
                    "id": "u1",
                    "metadataId": "label-update-one",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": {
                        "query": format!("{{\"_id\": \"{label_id}\"}}"),
                        "data": "{\"description\": \"{{local.components.t1.returnValues.model.description}}+1\"}"
                    }
                }
            }
        ],
        "edges": [
            {
                "source": "t1",
                "sourceHandle": "success",
                "target": "u1",
                "targetHandle": "in"
            }
        ]
    });

    let workflow_id = seed_workflow_with_graph(
        pool,
        &project,
        "Self Loop Label",
        "label-on-update",
        None,
        graph,
    )
    .await?;

    // Kick off the chain with one external update.
    app.service
        .update_one_by_id(
            label_table,
            Uuid::parse_str(&label_id)?,
            row(json!({ "description": "round0" })),
            None,
            &in_project(&project),
        )
        .await?;

    let engine = build_live_engine(&app);
    let executed = drain_workflow_jobs(pool, &engine).await?;
    assert_eq!(
        executed, MAX_RECORD_TRIGGER_SELF_DEPTH,
        "self-triggering workflow must stop after {MAX_RECORD_TRIGGER_SELF_DEPTH} rounds"
    );

    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), MAX_RECORD_TRIGGER_SELF_DEPTH);
    let last_log = logs.last().ok_or("last run log")?;
    assert!(
        last_log.logs.contains("Stopped starting workflow")
            && last_log.logs.contains(&workflow_id)
            && last_log.logs.contains("record-trigger chain"),
        "expected loop cutoff explanation in final run log, got:\n{}",
        last_log.logs
    );
    // Earlier runs in the chain must not have been refused.
    for earlier in &logs[..MAX_RECORD_TRIGGER_SELF_DEPTH - 1] {
        assert!(
            !earlier.logs.contains("Stopped starting workflow"),
            "earlier run stopped prematurely:\n{}",
            earlier.logs
        );
    }

    Ok(())
}

/// Regression test for #21709: two workflows triggering each other through updates to different
/// columns (`A` watches `name` and updates `description`; `B` watches `description` and updates
/// `name`) stop after `MAX_RECORD_TRIGGER_SELF_DEPTH` rounds and log why.
#[tokio::test]
async fn mutually_triggering_workflows_stop_and_log_why() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let label_table = find_table("Label").ok_or("Label table")?;

    let created_label = app
        .service
        .create(
            label_table,
            row(json!({
                "projectId": project,
                "name": "ping",
                "color": "#00aa00",
                "description": "pong",
            })),
            &in_project(&project),
            Vec::new(),
        )
        .await?
        .record;
    let label_id = created_label["_id"]
        .as_str()
        .ok_or("label _id")?
        .to_string();

    let graph_a = json!({
        "nodes": [
            {
                "id": "t1",
                "data": {
                    "id": "t1",
                    "metadataId": "label-on-update",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {
                        "listen-on": "{\"name\": true}",
                        "select": "{\"description\": true}"
                    }
                }
            },
            {
                "id": "u1",
                "data": {
                    "id": "u1",
                    "metadataId": "label-update-one",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": {
                        "query": format!("{{\"_id\": \"{label_id}\"}}"),
                        "data": "{\"description\": \"{{local.components.t1.returnValues.model.description}}a\"}"
                    }
                }
            }
        ],
        "edges": [
            { "source": "t1", "sourceHandle": "success", "target": "u1", "targetHandle": "in" }
        ]
    });
    let graph_b = json!({
        "nodes": [
            {
                "id": "t1",
                "data": {
                    "id": "t1",
                    "metadataId": "label-on-update",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {
                        "listen-on": "{\"description\": true}",
                        "select": "{\"name\": true}"
                    }
                }
            },
            {
                "id": "u1",
                "data": {
                    "id": "u1",
                    "metadataId": "label-update-one",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": {
                        "query": format!("{{\"_id\": \"{label_id}\"}}"),
                        "data": "{\"name\": \"{{local.components.t1.returnValues.model.name}}b\"}"
                    }
                }
            }
        ],
        "edges": [
            { "source": "t1", "sourceHandle": "success", "target": "u1", "targetHandle": "in" }
        ]
    });

    let wf_a = seed_workflow_with_graph(
        pool,
        &project,
        "Ping A",
        "label-on-update",
        Some(json!({ "listen-on": { "name": true } })),
        graph_a,
    )
    .await?;
    let wf_b = seed_workflow_with_graph(
        pool,
        &project,
        "Pong B",
        "label-on-update",
        Some(json!({ "listen-on": { "description": true } })),
        graph_b,
    )
    .await?;

    // External update to `name` starts A -> B -> A -> B ...
    app.service
        .update_one_by_id(
            label_table,
            Uuid::parse_str(&label_id)?,
            row(json!({ "name": "ping0" })),
            None,
            &in_project(&project),
        )
        .await?;

    let engine = build_live_engine(&app);
    let executed = drain_workflow_jobs(pool, &engine).await?;
    assert_eq!(
        executed,
        MAX_RECORD_TRIGGER_SELF_DEPTH * 2,
        "A and B should each run {MAX_RECORD_TRIGGER_SELF_DEPTH} times before stopping"
    );

    let logs = run_logs(pool, &project).await?;
    assert_eq!(
        logs.iter().filter(|l| l.workflow_id == wf_a).count(),
        MAX_RECORD_TRIGGER_SELF_DEPTH
    );
    assert_eq!(
        logs.iter().filter(|l| l.workflow_id == wf_b).count(),
        MAX_RECORD_TRIGGER_SELF_DEPTH
    );
    let last_log = logs.last().ok_or("last log")?;
    assert!(
        last_log.logs.contains("Stopped starting workflow") && last_log.logs.contains(&wf_a),
        "expected mutual-loop stop notice naming {wf_a}, got:\n{}",
        last_log.logs
    );

    Ok(())
}

/// Regression test for #21709: a chain of distinct workflows stops once total chain depth hits
/// `MAX_RECORD_TRIGGER_CHAIN_DEPTH` and reports the reason through `left_undone::heard`.
#[tokio::test]
async fn distinct_workflow_chain_stops_at_max_chain_depth_and_tells_caller() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let listener = seed_workflow(pool, &project, "label-on-create", None, ON).await?;

    let deep_chain: Vec<String> = (0..MAX_RECORD_TRIGGER_CHAIN_DEPTH)
        .map(|_| Uuid::new_v4().to_string())
        .collect();
    let event = WorkflowTriggerEvent {
        trigger_chain: deep_chain,
        ..created("Label", Uuid::new_v4(), &project)
    };
    let (started, notes) = heard(app.emitter.start_runs(&event)).await;
    assert!(
        started?.is_empty(),
        "workflow must not start past max depth"
    );
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains(&listener) && notes[0].contains("record-trigger chain reached depth"),
        "unexpected left_undone note: {notes:?}"
    );
    assert!(run_logs(pool, &project).await?.is_empty());

    Ok(())
}
