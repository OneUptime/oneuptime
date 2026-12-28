//! A workflow changed from a conversation (#17311), its saves counted and its versions kept as a
//! server keeps them: what the card says of the change, what becomes of a save that comes in
//! between, and what is not made when nobody is asked.

use ou_ai::ask_ai::actions::ask_ai_action;
use ou_ai::setup_actions::plan_limits::PlanLimits;
use ou_ai::setup_actions::words::english_lines;
use ou_ai::setup_actions::{ActionFailure, ActionResult, Prepared, SetupActionContext};
use ou_db_pg::{find_table, HookContext, InteractionProps, ModelHooks, UpdateBy};
use ou_workflow::builder::{build_graph_over, read_workflow_draft};

use super::*;

/// The workflow the conversations change. Run by hand, it writes to its log and tells Slack.
const WORKFLOW: &str = "6f0d1c5e-6a4e-4f0e-9a59-6d7f3a1c2b10";
/// The workflow's steps read, as a change takes them.
const READ_STEPS: Reply = Reply::Call(
    "query_workflows",
    r#"{ "workflowId": "6f0d1c5e-6a4e-4f0e-9a59-6d7f3a1c2b10", "includeSteps": true }"#,
);
/// What it writes to its log changed, and every other step left as it is.
const SAY_DONE: &str = r#"{
    "workflowId": "6f0d1c5e-6a4e-4f0e-9a59-6d7f3a1c2b10",
    "steps": [
        { "id": "start", "componentId": "manual" },
        { "id": "note", "componentId": "log", "arguments": { "value": "Done" } },
        { "id": "tell", "componentId": "slack-send-message-to-channel" }
    ],
    "connections": [{ "from": "start", "to": "note" }, { "from": "note", "to": "tell" }]
}"#;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The workflow's steps, what it writes to its log being `line`.
fn steps(line: &str) -> Value {
    json!({
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "note", "componentId": "log", "arguments": { "value": line } },
            { "id": "tell", "componentId": "slack-send-message-to-channel", "arguments": {
                "webhook-url": "https://slack.example.com/hooks/tell", "text": "Started by hand"
            } }
        ],
        "connections": [{ "from": "start", "to": "note" }, { "from": "note", "to": "tell" }]
    })
}

/// The same with an email sent after it told Slack.
fn steps_with_mail(line: &str) -> Value {
    let mut steps = steps(line);
    if let Some(list) = steps["steps"].as_array_mut() {
        list.push(
            json!({ "id": "mail", "componentId": "send-email", "arguments": {
            "from": "ops@example.com",
            "to": "team@example.com",
            "smtp-host": "smtp.example.com",
            "smtp-port": 587,
            "smtp-password": "hunter2"
        } }),
        );
    }
    if let Some(list) = steps["connections"].as_array_mut() {
        list.push(json!({ "from": "tell", "to": "mail" }));
    }
    steps
}

/// The graph the Builder saves for `steps`, over the one there is.
fn graph_of(steps: Value, over: Option<&Value>) -> Value {
    build_graph_over(&read_workflow_draft(&object(steps)), over, &mut || {
        Uuid::new_v4().to_string()
    })
}

/// The arguments a step of `graph` is saved with.
fn settings<'a>(graph: &'a Value, step: &str) -> &'a Value {
    graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|node| node["data"]["id"] == step)
        .map_or(&Value::Null, |node| &node["data"]["arguments"])
}

/// The steps of a graph, by id, in its order.
fn step_ids(graph: &Value) -> Vec<&str> {
    graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| node["data"]["id"].as_str())
        .collect()
}

/// A person who may change what `f`'s project holds.
fn signed_in(f: &Fixture, person: Uuid) -> InteractionProps {
    let mut props = InteractionProps::for_user(person.to_string(), Some(f.project.to_string()));
    props.user_tenant_access_permission.insert(
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// What a conversation of the asker's acts with, on no page; nobody keeps what it was shown.
fn acting(f: &Fixture, service: &Arc<PgService>) -> SetupActionContext {
    SetupActionContext {
        project_id: f.project,
        conversation: None,
        props: signed_in(f, f.asker),
        service: Arc::clone(service),
        pool: f.pool.clone(),
        language: None,
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    }
}

/// A server whose model answers from `script`, its project with the workflow, saved three times.
async fn server(pool: PgPool, script: Vec<Reply>, is_on: bool) -> Result<Fixture, Failure> {
    let f = fixture_with(pool, ScriptedProjectLlm::new(script), None, true).await?;
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "graph", "graphRevision")
           VALUES ($1, 1, $2, 'Tell Slack', 'tell-slack', $3, $4, 3)"#,
    )
    .bind(Uuid::parse_str(WORKFLOW)?)
    .bind(f.project)
    .bind(is_on)
    .bind(graph_of(steps("Started"), None))
    .execute(&f.pool)
    .await?;
    Ok(f)
}

/// The workflow's graph as it is saved, and how many times it was.
async fn saved(f: &Fixture, workflow: Uuid) -> Result<(Value, i32), Failure> {
    Ok(
        sqlx::query_as(r#"SELECT "graph", "graphRevision" FROM "Workflow" WHERE "_id" = $1"#)
            .bind(workflow)
            .fetch_one(&f.pool)
            .await?,
    )
}

/// What `person` saves in the Builder: the workflow with these steps.
async fn saves_in_builder(
    f: &Fixture,
    person: Uuid,
    workflow: Uuid,
    steps: Value,
) -> Result<(), Failure> {
    let (graph, _) = saved(f, workflow).await?;
    let graph = json!({ "graph": graph_of(steps, Some(&graph)) });
    let update = UpdateBy::by_id(workflow, object(graph), signed_in(f, person));
    let table = find_table("Workflow").ok_or("the Workflow table")?;
    assert_eq!(f.service.update_by(table, update).await?, 1);
    Ok(())
}

/// What a change is proposed as.
async fn propose(arguments: Value, ctx: &SetupActionContext) -> Result<Prepared, Failure> {
    let action = ask_ai_action("update_workflow").ok_or("the action")?;
    Ok(action.prepare(object(arguments), ctx).await)
}

/// What a change that was approved came to, or the words it was refused with.
async fn make(
    approved: &Prepared,
    ctx: &SetupActionContext,
) -> Result<Result<ActionResult, String>, Failure> {
    let action = ask_ai_action("update_workflow").ok_or("the action")?;
    Ok(match action.execute(&approved.arguments, ctx).await {
        Ok(made) => Ok(made),
        Err(ActionFailure::Conflict(words)) => Err(words),
        Err(other) => return Err(format!("refused for another reason: {other:?}").into()),
    })
}

/// The versions a workflow's history keeps, the first one first: the number, what kind of change
/// it is, who made it, what made it for them, and the version it brings back.
async fn versions(f: &Fixture, workflow: Uuid) -> Result<Vec<Value>, Failure> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_array(
                      "versionNumber", "versionType", "createdByUserId", "savedThrough",
                      "restoredFromVersionNumber"
                  )
           FROM "WorkflowVersion" WHERE "workflowId" = $1 ORDER BY "versionNumber""#,
    )
    .bind(workflow)
    .fetch_all(&f.pool)
    .await?)
}

/// A question of the asker's, in `conversation` when it goes on with one.
fn question(permission_mode: &str, conversation: Option<Uuid>) -> Value {
    json!({
        "content": "Have Tell Slack write Done to its log.",
        "conversationId": conversation.map(|id| id.to_string()),
        "permissionMode": permission_mode,
        "language": "en"
    })
}

#[tokio::test]
async fn the_card_says_what_a_change_does_to_the_workflow() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), true).await?;
    let ctx = acting(&f, &f.service);
    let mail = &steps_with_mail("Done")["steps"][3];
    let change = json!({
        "workflowId": WORKFLOW,
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "note", "componentId": "log", "arguments": { "value": "Done" } },
            mail
        ],
        "connections": [{ "from": "start", "to": "note" }, { "from": "note", "to": "mail" }],
        // Only OneUptime says what a change was proposed on.
        "proposedOn": { "graphRevision": 99, "steps": [] }
    });
    let proposed = propose(change, &ctx).await?;
    let title = proposed.words.title.as_ref().map(|title| title.english());
    assert_eq!(title.as_deref(), Some("Update workflow Tell Slack"));
    assert_eq!(
        english_lines(&proposed.words.description),
        "Adds Send Email. Removes Send Message to Slack. Changes Log. This workflow is on, so its next run uses the change."
    );
    assert_eq!(proposed.arguments["proposedOn"]["graphRevision"], 3);

    // A new name changes no step, and what stays as it is is no change.
    for change in [
        json!({ "workflowId": WORKFLOW, "name": "Tell the team" }),
        json!({ "workflowId": WORKFLOW, "steps": steps("Started")["steps"], "connections": steps("Started")["connections"] }),
    ] {
        assert_eq!(
            english_lines(&propose(change, &ctx).await?.words.description),
            "This workflow is on, so its next run uses the change."
        );
    }
    sqlx::query(r#"UPDATE "Workflow" SET "isEnabled" = FALSE"#)
        .execute(&f.pool)
        .await?;
    let proposed = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;
    assert_eq!(english_lines(&proposed.words.description), "Changes Log.");
    Ok(())
}

#[tokio::test]
async fn a_change_keeps_what_somebody_saved_after_it_was_proposed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), true).await?;
    let ctx = acting(&f, &f.service);
    let workflow = Uuid::parse_str(WORKFLOW)?;
    let (before, _) = saved(&f, workflow).await?;
    let proposed = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;
    saves_in_builder(&f, f.colleague, workflow, steps_with_mail("Started")).await?;

    let made = make(&proposed, &ctx).await??;
    assert!(
        made.text_for_llm.starts_with("Updated workflow \"Tell Slack\". It had been saved again after this change was proposed (it added Send Email). That save changed other steps, so it was kept, and this change was made on top of it. Tell the user the workflow had changed since you proposed this, and that what was saved then was kept."),
        "{}",
        made.text_for_llm
    );
    let card = made.card.ok_or("a card")?.to_widget("W1", "C1");
    assert_eq!(card["title"], "Workflow updated");
    assert_eq!(
        card["data"]["subheading"],
        "Turned on: its next run uses this · Changes saved after this was proposed were kept"
    );

    let (graph, revision) = saved(&f, workflow).await?;
    assert_eq!(revision, 5);
    assert_eq!(step_ids(&graph), ["start", "note", "tell", "mail"]);
    assert_eq!(settings(&graph, "note")["value"], "Done");
    assert_eq!(settings(&graph, "mail")["smtp-password"], "hunter2");
    // The step whose settings the change left out has them still, on the card it had.
    assert_eq!(settings(&graph, "tell"), settings(&before, "tell"));
    assert_eq!(graph["nodes"][2]["id"], before["nodes"][2]["id"]);
    assert_eq!(graph["edges"].as_array().map(Vec::len), Some(3));
    Ok(())
}

#[tokio::test]
async fn a_change_to_a_step_somebody_changed_since_is_refused_and_names_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), true).await?;
    let ctx = acting(&f, &f.service);
    let workflow = Uuid::parse_str(WORKFLOW)?;
    let proposed = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;
    saves_in_builder(&f, f.colleague, workflow, steps("Begun")).await?;
    let theirs = saved(&f, workflow).await?;

    let refused = make(&proposed, &ctx).await?.err().ok_or("it was made")?;
    assert!(
        refused.starts_with("This workflow was saved again after this change was proposed, and that save changed steps this change touches too: \"Log\" (note). So this change was not made, and nothing was changed."),
        "{refused}"
    );
    assert_eq!(saved(&f, workflow).await?, theirs);

    // Proposed again on the workflow as it is, it is made.
    let again = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;
    make(&again, &ctx).await??;
    let (graph, _) = saved(&f, workflow).await?;
    assert_eq!(settings(&graph, "note")["value"], "Done");
    Ok(())
}

/// Saves of somebody else's, each of which lands while another save is being made.
#[derive(Debug)]
struct SavedMeanwhile {
    through: Arc<PgService>,
    saves: Mutex<Vec<UpdateBy>>,
}

#[async_trait]
impl ModelHooks for SavedMeanwhile {
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let save = self.saves.lock().pop();
        if let Some(save) = save {
            self.through.update_by(ctx.table, save).await?;
        }
        Ok(())
    }
}

/// The server's service, under whose saves these land.
fn service_with(f: &Fixture, saves: Vec<UpdateBy>) -> Result<Arc<PgService>, Failure> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(
        &mut hooks,
        &ou_model_hooks::ModelHookDeps::new().with_postgres(f.pool.clone()),
    )?;
    hooks.register_additional(
        "Workflow",
        Arc::new(SavedMeanwhile {
            through: Arc::clone(&f.service),
            saves: Mutex::new(saves),
        }),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(f.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

#[tokio::test]
async fn a_save_that_lands_while_a_change_is_made_is_not_replaced() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), true).await?;
    let workflow = Uuid::parse_str(WORKFLOW)?;
    let (graph, _) = saved(&f, workflow).await?;
    let save = |data: Value| UpdateBy::by_id(workflow, object(data), signed_in(&f, f.colleague));
    let theirs = json!({ "graph": graph_of(steps_with_mail("Started"), Some(&graph)) });
    let ctx = acting(&f, &service_with(&f, vec![save(theirs)])?);
    let proposed = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;

    let made = make(&proposed, &ctx).await??;
    assert!(
        made.text_for_llm.contains("(it added Send Email)"),
        "{}",
        made.text_for_llm
    );
    let (graph, revision) = saved(&f, workflow).await?;
    assert_eq!(revision, 5);
    assert_eq!(step_ids(&graph), ["start", "note", "tell", "mail"]);
    assert_eq!(settings(&graph, "note")["value"], "Done");

    // A save of anything else of the workflow, too: a new name, and nothing of its steps.
    let ctx = acting(
        &f,
        &service_with(&f, vec![save(json!({ "name": "Tell the team" }))])?,
    );
    let change = json!({ "workflowId": WORKFLOW, "steps": steps_with_mail("Ended")["steps"], "connections": steps_with_mail("Ended")["connections"] });
    let made = make(&propose(change, &ctx).await?, &ctx).await??;
    assert!(
        made.text_for_llm
            .starts_with("Updated workflow \"Tell the team\". Its id is "),
        "{}",
        made.text_for_llm
    );

    // One that is saved again each time is left as it is.
    let renames = ["One", "Two", "Three"].map(|name| save(json!({ "name": name })));
    let ctx = acting(&f, &service_with(&f, renames.to_vec())?);
    let before = saved(&f, workflow).await?;
    let proposed = propose(serde_json::from_str(SAY_DONE)?, &ctx).await?;
    let refused = make(&proposed, &ctx).await?.err().ok_or("it was made")?;
    assert!(
        refused.starts_with("This workflow kept being saved while this change was being made, so it was not made, and nothing was changed."),
        "{refused}"
    );
    assert_eq!(saved(&f, workflow).await?, before);
    Ok(())
}

#[tokio::test]
async fn what_ask_ai_makes_and_changes_is_a_version_that_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), true).await?;
    let ctx = acting(&f, &f.service);
    let create = ask_ai_action("create_workflow").ok_or("the action")?;
    let mut draft = object(steps("Started"));
    draft.insert("name".to_string(), json!("Ask AI's own"));
    let made = create.prepare(draft, &ctx).await.arguments;
    let made = create
        .execute(&made, &ctx)
        .await
        .map_err(|error| format!("{error:?}"))?;
    let id = made
        .citation_target
        .as_ref()
        .and_then(|target| target["params"]["workflowId"].as_str())
        .ok_or("the workflow's id")?;
    let workflow = Uuid::parse_str(id)?;
    let asker = f.asker;
    let mut history = vec![json!([1, "Created", asker, "AskAi", null])];
    assert_eq!(versions(&f, workflow).await?, history);

    // The same person changes it in the Builder, and has Ask AI change it right after.
    saves_in_builder(&f, asker, workflow, steps("Begun")).await?;
    let (in_builder, _) = saved(&f, workflow).await?;
    let mut change: Value = serde_json::from_str(SAY_DONE)?;
    change["workflowId"] = json!(id);
    make(&propose(change, &ctx).await?, &ctx).await??;
    history.push(json!([2, "Changed", asker, null, null]));
    history.push(json!([3, "Changed", asker, "AskAi", null]));
    assert_eq!(versions(&f, workflow).await?, history);

    // What was there before Ask AI's change can be brought back from the history.
    let kept: Value = sqlx::query_scalar(
        r#"SELECT "graph" FROM "WorkflowVersion" WHERE "workflowId" = $1 AND "versionNumber" = 2"#,
    )
    .bind(workflow)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(settings(&kept, "note"), settings(&in_builder, "note"));
    let restore = UpdateBy::by_id(
        workflow,
        object(json!({ "graph": kept })),
        signed_in(&f, asker),
    );
    let table = find_table("Workflow").ok_or("the Workflow table")?;
    f.service.update_by(table, restore).await?;
    history.push(json!([4, "Restored", asker, null, 2]));
    assert_eq!(versions(&f, workflow).await?, history);
    let (graph, _) = saved(&f, workflow).await?;
    assert_eq!(settings(&graph, "note")["value"], "Begun");
    Ok(())
}

#[tokio::test]
async fn a_setting_ask_ai_could_not_read_whole_stays_as_it_is_saved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(pool, Vec::new(), false).await?;
    let ctx = acting(&f, &f.service);
    let workflow = Uuid::parse_str(WORKFLOW)?;
    saves_in_builder(
        &f,
        f.colleague,
        workflow,
        steps_with_mail("Started by ada@example.com"),
    )
    .await?;
    let (before, _) = saved(&f, workflow).await?;
    // As it was shown, but for a line it wrote anew around an address it never saw.
    let change = json!({
        "workflowId": WORKFLOW,
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "note", "componentId": "log", "arguments": { "value": "Ended by [redacted-email]" } },
            { "id": "tell", "componentId": "slack-send-message-to-channel" },
            { "id": "mail", "componentId": "send-email", "arguments": {
                "from": "[redacted-email]", "to": "[redacted-email]", "subject": "Started",
                "smtp-host": "smtp.example.com", "smtp-port": 587, "smtp-password": "[hidden]"
            } }
        ],
        "connections": steps_with_mail("")["connections"]
    });
    let made = make(&propose(change, &ctx).await?, &ctx).await??;
    assert!(
        made.text_for_llm.contains("Not changed, because a part of the value you wrote was hidden from you: \"Value\" of \"Log\" (note). What was saved there stays. Tell the user to set it in the Builder."),
        "{}",
        made.text_for_llm
    );
    let (graph, _) = saved(&f, workflow).await?;
    assert_eq!(settings(&graph, "note"), settings(&before, "note"));
    let mut mail = settings(&before, "mail").clone();
    mail["subject"] = json!("Started");
    assert_eq!(settings(&graph, "mail"), &mail);
    Ok(())
}

/// Each action of an answer: how it ended, and what is said of it.
fn outcomes(actions: &Value) -> Vec<(&str, &str)> {
    actions
        .as_array()
        .into_iter()
        .flatten()
        .map(|action| {
            (
                action["status"].as_str().unwrap_or_default(),
                action["resultSummary"].as_str().unwrap_or_default(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_run_changes_only_steps_ask_ai_has_read_as_they_are() -> TestResult {
    const NOT_READ: (&str, &str) = (
        "Skipped",
        "Not made: Ask AI had not read the workflow's steps.",
    );
    const MADE: (&str, &str) = ("Executed", "Updated workflow \"Tell Slack\"");
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(
        pool,
        vec![
            Reply::Call("update_workflow", SAY_DONE),
            // Asked for with the change, the read comes too late for it.
            Reply::Calls(vec![
                (
                    "query_workflows",
                    r#"{ "workflowId": "6f0d1c5e-6a4e-4f0e-9a59-6d7f3a1c2b10", "includeSteps": true }"#,
                ),
                ("update_workflow", SAY_DONE),
            ]),
            Reply::Call("update_workflow", SAY_DONE),
            Reply::Answer("It writes Done now [C2]."),
            // The next question.
            Reply::Call("update_workflow", SAY_DONE),
            READ_STEPS,
            Reply::Answer("Somebody added an email."),
        ],
        true,
    )
    .await?;
    let workflow = Uuid::parse_str(WORKFLOW)?;
    let asked = f.ask(question("AutoRun", None)).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(outcomes(&actions), [NOT_READ, NOT_READ, MADE]);
    for (call, starts) in [
        ("call-update_workflow", "Not done: You have not read this workflow's steps, so this change would remove or change steps you have not seen: \"Log\" (note). So it was not made, and nothing was changed."),
        ("call-update_workflow-2", "Not done: You have not read this workflow's steps"),
        ("call-update_workflow-3", "Updated workflow \"Tell Slack\"."),
    ] {
        let told = told_for(&f.llm, call);
        assert!(told.contains(starts), "{call}: {told}");
    }
    assert_eq!(saved(&f, workflow).await?.1, 4);
    // What it saw stays with the answer: the whole workflow, then the steps it changed.
    let seen: Vec<(&Value, &Value)> = citations
        .as_array()
        .into_iter()
        .flatten()
        .map(|citation| {
            let seen = &citation["recordSeen"];
            (&seen["revision"], &seen["isPartial"])
        })
        .collect();
    assert_eq!(seen, [(&json!(3), &Value::Null), (&json!(4), &json!(true))]);
    f.titled(asked.conversation, TITLE).await?;

    // Somebody adds a step, which a change written from what was read before would take out.
    saves_in_builder(&f, f.colleague, workflow, steps_with_mail("Done")).await?;
    let theirs = saved(&f, workflow).await?;
    let asked = f.ask(question("AutoRun", Some(asked.conversation))).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(
        outcomes(&actions),
        [(
            "Skipped",
            "Not made: the workflow was saved after Ask AI read it."
        )]
    );
    let told = told_for(&f.llm, "call-update_workflow");
    assert!(
        told.contains("Not done: This workflow was saved after you last read its steps, and this change would undo what was saved since: \"Send Email\" (mail). So it was not made, and nothing was changed."),
        "{told}"
    );
    assert_eq!(saved(&f, workflow).await?, theirs);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_is_approved_on_its_card_and_made_on_top_of_a_later_save() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // Asked on the workflow's own page, the change does not say which one it is of.
    let mut change: Map<String, Value> = serde_json::from_str(SAY_DONE)?;
    change.remove("workflowId");
    let f = server(
        pool,
        vec![
            Reply::Call("update_workflow", serde_json::to_string(&change)?.leak()),
            Reply::Answer("It writes Done now [C1]."),
        ],
        true,
    )
    .await?;
    let workflow = Uuid::parse_str(WORKFLOW)?;
    let mut on_its_page = question("AskForApproval", None);
    on_its_page["pageContext"] = json!({ "type": "Workflow", "entityId": WORKFLOW });
    let asked = f.ask(on_its_page).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["title"], "Update workflow Tell Slack");
    // Nothing that is not true: the card tells who approves what Ask AI did not look at.
    assert_eq!(
        actions[0]["description"],
        "Changes Log. Ask AI wrote this change without reading the workflow's steps, so it may remove or change steps it has not seen. This workflow is on, so its next run uses the change."
    );

    saves_in_builder(&f, f.colleague, workflow, steps_with_mail("Started")).await?;
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
                "language": "en"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Executed");
    let told = told_for(&f.llm, "call-update_workflow");
    assert!(told.contains("(it added Send Email)"), "{told}");
    let (graph, _) = saved(&f, workflow).await?;
    assert_eq!(step_ids(&graph), ["start", "note", "tell", "mail"]);
    assert_eq!(settings(&graph, "note")["value"], "Done");
    Ok(())
}

/// When `query_workflows` fails (for example, the caller has no ReadWorkflow permission),
/// `run_workflow_read` surfaces the error back to the model cleanly without crashing the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_read_error_is_reported_back_to_the_model() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = server(
        pool,
        vec![READ_STEPS, Reply::Answer("I could not read that workflow.")],
        true,
    )
    .await?;
    let no_workflows = seed_user(&f.pool).await?;
    f.resolver.set_user_tenant_permissions(
        no_workflows.to_string(),
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadWorkflow"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let (status, reply) = f
        .post_as(
            no_workflows,
            f.project,
            "send-message",
            json!({
                "content": "Inspect Tell Slack workflow steps",
                "permissionMode": "ReadOnly",
                "language": "en"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let run = Uuid::parse_str(reply["aiRunId"].as_str().ok_or("no run")?)?;
    assert_eq!(f.finished(run).await?, "Completed");
    let told = told_for(&f.llm, "call-query_workflows");
    assert!(
        told.contains("Error executing query_workflows:")
            || told.contains("does not have permission"),
        "{told}"
    );
    Ok(())
}
