//! What a run says of a step that PostgreSQL's store refuses, in its log and as the reason of the
//! step's Error output: which step it was, what the step was held to, and what to change (#17275).

use std::sync::Arc;

use ou_db_pg::rbac::plan_required_message;
use ou_db_pg::table_permission::missing_table_permission_refusal;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DatabaseRequestType, PgService, PgServiceConfig, PlanType, ProjectPlan, RbacEngine,
    SqlxPgExecutor, UserPermission, PLAN_UNKNOWN_MESSAGE,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, PgBaseModelStore,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowNode, WorkflowRunAs,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const AS_ADMIN: &str = "Workflow steps can do only what a Project Admin of this project can do";

/// A project, and an engine whose steps act on it.
struct Place {
    _database: TestPgDatabase,
    pool: PgPool,
    workflows: Arc<InMemoryWorkflowStore>,
    engine: WorkflowEngine,
    project: String,
}

async fn start(rbac: RbacEngine) -> Fallible<Option<Place>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let project = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Project\" (\"_id\", version, name, slug) VALUES ($1::uuid, 1, 'Acme', $1)",
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let config = PgServiceConfig {
        rbac,
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    let workflows = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&workflows) as _, queue as _);
    engine.model_store = Arc::new(PgBaseModelStore::new(pool.clone(), service));
    Ok(Some(Place {
        _database: database,
        pool,
        workflows,
        engine,
        project,
    }))
}

impl Place {
    /// Runs a workflow that runs as `run_as` and whose one step is `component`: the step takes its
    /// Error output, whose reason is `said`, and the run's log has each of these lines.
    async fn refuses(
        &self,
        run_as: WorkflowRunAs,
        component: &str,
        settings: Value,
        said: &[String],
    ) -> Fallible<()> {
        let node = |id: &str, component: &str, arguments: Value| WorkflowNode {
            id: id.to_string(),
            is_trigger: component == "manual",
            component_id: component.to_string(),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
            title: None,
        };
        let workflow = Uuid::new_v4().to_string();
        self.workflows.upsert_workflow(WorkflowDefinition {
            id: workflow.clone(),
            project_id: self.project.clone(),
            name: "Keep the records tidy".to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: Some("manual".to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as,
            graph: WorkflowGraph {
                nodes: vec![
                    node("start", "manual", json!({})),
                    node("step", component, settings),
                ],
                edges: vec![WorkflowEdge {
                    source_node_id: "start".to_string(),
                    source_port_id: "success".to_string(),
                    target_node_id: "step".to_string(),
                }],
            },
        });
        let run = self
            .engine
            .execute(ExecuteWorkflowRequest {
                workflow_id: workflow,
                workflow_log_id: None,
                data: json!({}).into(),
                is_test_run: false,
                is_dry_run: false,
                call_chain: Vec::new(),
                run_only_component_id: None,
                pinned_step_outputs: Default::default(),
                resume_state: None,
                started_by_user_id: None,
                caller_run_as: None,
                timeout_ms: None,
                fail_on_unresolved_references: false,
                record_trigger_chain: Vec::new(),
            })
            .await?;
        let step = run.step_trace.iter().find(|step| step.node_id == "step");
        let step = step.ok_or_else(|| format!("the step did not run: {}", run.logs))?;
        assert_eq!(step.execute_port, "error", "{}", run.logs);
        assert_eq!(step.executed_port_reason, Some(said.join(" ")));
        for line in said {
            assert!(
                run.logs
                    .lines()
                    .any(|written| written.ends_with(&format!(": {line}"))),
                "not in the log: {line}\n{}",
                run.logs
            );
        }
        Ok(())
    }
}

/// A Project Owner reads which permissions the step acts with, and that theirs are not among
/// them: a Project Admin's, a Project Owner's, or those of the custom role by its name.
#[tokio::test]
async fn a_refused_step_says_what_its_workflow_runs_as() -> Fallible<()> {
    let Some(place) = start(RbacEngine::new()).await? else {
        return Ok(());
    };
    let responders = WorkflowRunAs::CustomRole {
        role_id: Uuid::new_v4().to_string(),
        role_name: Some("Responders".to_string()),
        permissions: vec![UserPermission::allow("ReadProjectIncident")],
    };
    let nobody = "Incident Feed records cannot be deleted through the Dashboard or the API: OneUptime keeps them itself.";
    let label = find_table("Label").ok_or("Label")?;
    let create = DatabaseRequestType::Create;
    let who_may = RbacEngine::table_permissions(label, create);
    let ask = missing_table_permission_refusal(label, create, who_may, None);
    assert!(ask.contains("Ask a Project Owner"), "{ask}");
    for (run_as, component, settings, said) in [
        (
            WorkflowRunAs::Default,
            "incident-feed-delete-one",
            json!({ "query": {} }),
            format!("\"Delete One Incident Feed\" was refused. {AS_ADMIN}: {nobody}"),
        ),
        (
            WorkflowRunAs::ProjectOwner,
            "incident-feed-delete-one",
            json!({ "query": {} }),
            format!("\"Delete One Incident Feed\" was refused. This workflow runs as Project Owner, so its steps can do only what a Project Owner of this project can do: {nobody}"),
        ),
        (
            responders,
            "label-create-one",
            json!({ "json": { "name": "a", "color": "#ffffff" } }),
            format!("\"Create One Label\" was refused. This workflow runs as the custom role \"Responders\", so its steps can do only what that role allows: {ask}"),
        ),
    ] {
        place.refuses(run_as, component, settings, &[said]).await?;
    }

    // Some changes no such step makes, whatever else it may do: the reason alone says who can.
    let team = "Workflows that run with the default permissions don't change who has access to this project, so this step can't create Teams. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Create Team.";
    let said = [format!("\"Create One Team\" was refused. {team}")];
    let settings = json!({ "json": { "name": "Responders" } });
    place
        .refuses(WorkflowRunAs::Default, "team-create-one", settings, &said)
        .await?;
    let labels: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"Label\"")
        .fetch_one(&place.pool)
        .await?;
    assert_eq!(labels, 0);
    Ok(())
}

/// On OneUptime Cloud, a step the project's plan does not have says that it is the plan, and one
/// that ran while the plan could not be read says that instead.
#[tokio::test]
async fn a_refusal_because_of_the_plan_says_that_it_is_the_plan() -> Fallible<()> {
    let rbac = RbacEngine::new().with_billing_enabled(true);
    let Some(place) = start(rbac).await? else {
        return Ok(());
    };
    let create = || json!({ "json": { "name": "a", "color": "#ffffff" } });
    let unknown = [format!(
        "\"Create One Label\" did not run: {PLAN_UNKNOWN_MESSAGE}"
    )];
    place
        .refuses(
            WorkflowRunAs::Default,
            "label-create-one",
            create(),
            &unknown,
        )
        .await?;
    place.workflows.set_project_plan(
        &place.project,
        ProjectPlan {
            plan: PlanType::Free,
            is_subscription_unpaid: false,
        },
    );
    let growth = [format!(
        "\"Create One Label\" was refused because of this project's plan: {}",
        plan_required_message(PlanType::Growth)
    )];
    place
        .refuses(
            WorkflowRunAs::Default,
            "label-create-one",
            create(),
            &growth,
        )
        .await
}

/// After a column that does not exist come those that do, whether an update writes it or a find
/// asks for it; and an incident's template in JSON Object is pointed at the setting for it.
#[tokio::test]
async fn a_refused_column_is_followed_by_what_to_write_instead() -> Fallible<()> {
    let Some(place) = start(RbacEngine::new()).await? else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO \"Label\" (\"_id\", version, \"projectId\", name, slug, color) \
         VALUES (gen_random_uuid(), 1, $1::uuid, 'a', 'a', '#000000')",
    )
    .bind(&place.project)
    .execute(&place.pool)
    .await?;
    let label = find_table("Label").ok_or("Label")?;
    let columns = label.field_order();
    let mut sorted: Vec<&str> = columns.to_vec();
    sorted.sort_by_key(|name| name.to_lowercase());

    let query = json!({ "name": "a" });
    let in_data = json!({ "query": query, "data": { "titel": "b" } });
    let said = [
        "Unknown update column 'titel' on Label.".to_string(),
        format!("Tip: \"titel\" is not a column on Label. Check every key in this component's Query, Select and Data arguments. Columns you can use: {}.", sorted.join(", ")),
    ];
    place
        .refuses(WorkflowRunAs::Default, "label-update-one", in_data, &said)
        .await?;

    let in_select = json!({ "query": query, "select": { "titel": true } });
    let said = [format!(
        "Invalid select clause. Cannot select on \"titel\". This column does not exist on Label. Here are the columns you can select on instead: {}",
        columns.join(", ")
    )];
    place
        .refuses(WorkflowRunAs::Default, "label-find-one", in_select, &said)
        .await?;

    let template = Uuid::new_v4().to_string();
    let declared = json!({ "json": { "title": "Down", "createdIncidentTemplateId": template } });
    let said = [
        format!("\"Create One Incident\" was refused. {AS_ADMIN}: User is not allowed to create on createdIncidentTemplateId column of Incident. No permission allows it: the column is set by the server, not by a request."),
        "Tip: to declare the Incident from a template, pick the template under Incident Template on this step, and take \"createdIncidentTemplateId\" out of JSON Object.".to_string(),
    ];
    place
        .refuses(
            WorkflowRunAs::Default,
            "incident-create-one",
            declared,
            &said,
        )
        .await
}
