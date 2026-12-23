use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgHookRegistry,
    PgService, PgServiceConfig, SqlxPgExecutor, WriteSource,
};
use ou_workflow::builder::Argument;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    check_workflow_draft_text, custom_field_definitions, describe_setting, dropdown_option_values,
    find_workflow_components, is_workflow_read, read_workflow_name, settings_to_fill_in,
    title_of_step, utf16_prefix, CreateWorkflow, CHECK_WORKFLOW_DRAFT, CREATE_WORKFLOW,
    FIND_WORKFLOW_COMPONENTS,
};
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{SetupAction, SetupActionContext};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the hooks of Workflow are told of whose change each write is, which its version history
/// keeps.
#[derive(Debug, Default)]
struct WhoseChange(Mutex<Vec<Option<WriteSource>>>);

#[async_trait]
impl ModelHooks for WhoseChange {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.0.lock().push(create_by.props.write_source);
        Ok(OnCreate::new(create_by))
    }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[test]
fn workflow_helpers_cover_settings_custom_fields_dropdowns_and_utf16() {
    assert!(is_workflow_read(FIND_WORKFLOW_COMPONENTS));
    assert!(is_workflow_read(CHECK_WORKFLOW_DRAFT));
    assert!(!is_workflow_read(CREATE_WORKFLOW));

    let arg: Argument = serde_json::from_value(json!({
        "id": "severity",
        "name": "Severity",
        "type": "Dropdown",
        "required": true,
        "description": "Pick one",
        "placeholder": "P1",
        "choices": [{ "value": "high" }, { "value": "low" }],
        "linkedTable": "IncidentSeverity",
        "shownWhen": { "argumentId": "mode", "values": ["auto"] }
    }))
    .unwrap_or_else(|_| Argument {
        id: "fallback".to_string(),
        name: "Fallback".to_string(),
        input_type: "Text".to_string(),
        required: false,
        description: String::new(),
        placeholder: None,
        choices: None,
        linked_table: None,
        shown_when: None,
        not_required_when: None,
    });
    let described = describe_setting(&arg);
    assert_eq!(described["example"], "P1");
    assert_eq!(described["choices"], json!(["high", "low"]));
    assert_eq!(described["takesIdOf"], "IncidentSeverity");
    assert_eq!(described["onlyWhen"]["setting"], "mode");

    // All custom_field_definitions branches
    for (record, expected_table, expected_sort) in [
        ("Incident", "IncidentCustomField", "sortOrder"),
        ("IncidentTemplate", "IncidentCustomField", "sortOrder"),
        ("Alert", "AlertCustomField", "createdAt"),
        ("Monitor", "MonitorCustomField", "createdAt"),
        ("MonitorTemplate", "MonitorCustomField", "createdAt"),
        (
            "ScheduledMaintenance",
            "ScheduledMaintenanceCustomField",
            "createdAt",
        ),
        (
            "ScheduledMaintenanceTemplate",
            "ScheduledMaintenanceCustomField",
            "createdAt",
        ),
        ("StatusPage", "StatusPageCustomField", "createdAt"),
        (
            "OnCallDutyPolicy",
            "OnCallDutyPolicyCustomField",
            "createdAt",
        ),
        ("Team", "TeamCustomField", "createdAt"),
        ("ProjectUserProfile", "TeamMemberCustomField", "createdAt"),
        ("InventoryItem", "InventoryItemCustomField", "createdAt"),
        ("SecurityCase", "SecurityCaseCustomField", "createdAt"),
        ("Service", "ServiceCustomField", "createdAt"),
    ] {
        assert_eq!(
            custom_field_definitions(record),
            Some((expected_table, expected_sort))
        );
    }
    assert_eq!(custom_field_definitions("UnknownTable"), None);

    // dropdown_option_values: empty, structured JSON with color, unstructured JSON array, newline list
    assert!(dropdown_option_values(None).is_empty());
    assert!(dropdown_option_values(Some("   ")).is_empty());
    assert_eq!(
        dropdown_option_values(Some(
            r##"[{"value":"P1","color":"#f00"},{"label":"P2","color":"#0f0"},{"value":null,"label":"P3"},"raw",123]"##
        )),
        vec!["P1", "P2", "P3", "raw"]
    );
    assert_eq!(
        dropdown_option_values(Some("Alpha\n \nBeta\n")),
        vec!["Alpha", "Beta"]
    );

    // read_workflow_name errors + utf16_prefix + title_of_step fallback
    assert!(read_workflow_name(&Map::new()).is_err());
    let long_name = "a".repeat(101);
    assert!(read_workflow_name(&obj(json!({ "name": long_name }))).is_err());
    assert_eq!(utf16_prefix("hello😀world", 6), "hello");
    assert_eq!(utf16_prefix("short", 20), "short");
    assert_eq!(title_of_step("no-such-component"), "no-such-component");

    // Clean valid draft with no issues
    let clean = check_workflow_draft_text(&obj(json!({
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "log", "componentId": "log", "arguments": { "value": "hi" } }
        ],
        "connections": [{ "from": "start", "to": "log" }]
    })));
    assert!(clean.text.contains("can be saved"));
    assert_eq!(clean.row_count, 0);
    assert!(settings_to_fill_in(&[]).is_empty());
}

#[tokio::test]
async fn create_workflow_action_traits_and_live_pg_execute_and_custom_fields() -> TestResult {
    let action = CreateWorkflow;
    assert_eq!(action.name(), CREATE_WORKFLOW);
    assert!(!action.description().is_empty());
    assert!(action.input_schema().is_object());
    assert!(!action.required_permission_groups(&Map::new()).is_empty());
    assert_eq!(action.products(), &[ProductKey::Workflows]);
    assert_eq!(action.plan_order(), u32::MAX);
    assert!(!action.is_setup_action());
    let _untitled = action.title(&Map::new());
    let _titled = action.title(&obj(json!({ "name": "Notify" })));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'Wf User')"#,
    )
    .bind(user_id)
    .bind(format!("wf-{suffix}@example.com"))
    .bind(format!("wf-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'WF Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("wf-proj-{suffix}"))
    .execute(&pool)
    .await?;

    // Seed IncidentCustomField rows (one valid dropdown, one blank name to hit skip branch)
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField"
             ("_id", "version", "projectId", "name", "customFieldType", "dropdownOptions")
           VALUES
             ($1, 1, $3, 'Priority', 'Dropdown', $4),
             ($2, 1, $3, '   ', 'Text', NULL)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind("P1\nP2")
    .execute(&pool)
    .await?;

    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = Some(user_id.to_string());
    let whose_change = Arc::new(WhoseChange::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Workflow", whose_change.clone())?;
    let ctx = SetupActionContext {
        project_id,
        props,
        service: Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        )),
        pool: pool.clone(),
        language: None,
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    };

    // Exercise describe_custom_fields through find_workflow_components on incident-create-one
    let found = find_workflow_components(
        &obj(json!({ "componentIds": ["incident-create-one"] })),
        Some(&ctx),
    )
    .await
    .map_err(|e| format!("find failed: {e}"))?;
    assert!(found.text.contains("Priority"));
    assert!(found.text.contains("customFieldsAreWritten"));

    // Prepare & check
    let draft_args = obj(json!({
        "name": "Alert Slack",
        "description": "Posts to Slack on trigger",
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "tell", "componentId": "slack-send-message-to-channel", "arguments": { "text": "Hello" } }
        ],
        "connections": [{ "from": "start", "to": "tell" }]
    }));
    let prepared = action.prepare(draft_args.clone(), &ctx).await;
    assert_eq!(
        prepared.words.described_arguments,
        vec!["steps", "connections"]
    );
    assert!(action.check(&draft_args, &ctx).await.is_none());

    // Invalid draft fails execute cleanly
    let bad_args = obj(json!({ "name": "Empty", "steps": [], "connections": [] }));
    assert!(action.execute(&bad_args, &ctx).await.is_err());

    // Valid draft creates a workflow row and returns card with still-to-fill-in issues
    let executed = action
        .execute(&draft_args, &ctx)
        .await
        .map_err(|e| format!("execute failed: {e:?}"))?;
    assert_eq!(executed.row_count, 1);
    assert!(executed.text_for_llm.contains("The Builder says"));
    assert!(executed.card.is_some());
    // The person's workflow, made by Ask AI: its history says so.
    assert_eq!(*whose_change.0.lock(), [Some(WriteSource::AskAi)]);

    // Cleanup
    sqlx::query(r#"DELETE FROM "Workflow" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "IncidentCustomField" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    Ok(())
}
