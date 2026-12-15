//! The app's database layer: one `PgServiceConfig` every `PgService` is
//! built from, with every crate's model hooks, and the service the stores
//! share, on the app's own pool.

use ou_app::database::{model_hook_deps, register_model_hooks, workflow_hook_deps, AppDatabase};
use ou_app::datastores::Datastores;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, HookRegistryError, InteractionProps,
    PgHookRegistry,
};
use ou_model_hooks::ModelHookDeps;
use serde_json::{json, Map};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

use crate::support::{composition, Services, TestResult, LIMIT};

#[tokio::test]
async fn the_registry_holds_every_crates_hooks_once() -> TestResult {
    // The workflow models' hooks hold the app's pool; none of them runs here.
    let pool = PgPool::connect_lazy("postgres://localhost/unused")?;
    let workflow = workflow_hook_deps(&EnvSource::default(), &pool);
    let mut app = PgHookRegistry::new();
    register_model_hooks(&mut app, &ModelHookDeps::new(), &workflow)?;
    let mut each_crates = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut each_crates, &ModelHookDeps::new())?;
    ou_domain_incidents::hooks::register_model_hooks(
        &mut each_crates,
        &ou_domain_incidents::hooks::IncidentsHookDeps::new(false),
    )?;
    ou_ai::hooks::register_model_hooks(&mut each_crates)?;
    ou_notifications::model_hooks::register_model_hooks(&mut each_crates)?;
    ou_domain_core::hooks::register_model_hooks(&mut each_crates)?;
    ou_workflow::hooks::register_model_hooks(&mut each_crates, &workflow)?;
    ou_domain_platform::security_data_hooks::register_model_hooks(
        &mut each_crates,
        &ou_domain_platform::security_data_hooks::SecurityDataHookDeps::default(),
    )?;
    assert_eq!(app.table_names(), each_crates.table_names());
    // The incidents', the on-call policies', the AI models', the chat links',
    // the files', projects' and saved views' and the workflow variables' hooks
    // are Node's too: a person's AI conversations and runs' events are theirs,
    // a chat link is read only as signing in wrote it, and a person's saved
    // views are theirs but those shared with the project.
    let tables = app.table_names();
    for table in [
        "IncidentMember",
        "OnCallDutyPolicy",
        "UserOnCallCalendarFeed",
        "UserOnCallShiftReminderLog",
        "LlmProvider",
        "AIConversation",
        "AIConversationMessage",
        "AIRunEvent",
        "ExternalMcpToolReadOnlyMark",
        "WorkspaceUserAuthToken",
        "File",
        "Project",
        "TableView",
        "WorkflowVariable",
        "SecurityBlock",
        "SecurityAutomaticResponsePolicy",
    ] {
        assert!(tables.contains(&table), "{tables:?}");
    }
    // A model's hooks have one owner: registering a crate's again is refused
    // for every table it hooks.
    let mut again = app.clone();
    match register_model_hooks(
        &mut again,
        &ModelHookDeps::new().with_billing_enabled(true),
        &workflow,
    ) {
        Ok(()) => assert!(app.is_empty()),
        Err(error) => assert!(matches!(error, HookRegistryError::AlreadyRegistered(_))),
    }
    Ok(())
}

#[tokio::test]
async fn every_service_is_built_from_one_config_on_the_apps_pool() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (secret, previous) = (concat!("current-", "key"), concat!("earlier-", "key"));
    let env = services.env(&[
        ("ENCRYPTION_SECRET", secret),
        ("ENCRYPTION_SECRET_PREVIOUS", previous),
    ]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let config = database.config();
    assert_eq!(config.encryption_secret, secret);
    assert_eq!(config.previous_encryption_secret.as_deref(), Some(previous));
    // Model changes are published on Valkey and trigger enabled workflows; the
    // audit log belongs to the Enterprise module.
    assert!(config.realtime_emitter.is_some());
    assert!(config.audit_emitter.is_none());
    assert!(config.workflow_emitter.is_some());
    // An install that does not bill its projects, as BILLING_ENABLED says.
    assert!(!config.rbac.is_billing_enabled);
    let mut hooks = PgHookRegistry::new();
    let workflow = workflow_hook_deps(&env, &datastores.postgres);
    register_model_hooks(&mut hooks, &ModelHookDeps::new(), &workflow)?;
    assert_eq!(config.hooks.table_names(), hooks.table_names());

    // The shared service runs the same hooks, on the app's database.
    let service = database.service();
    assert_eq!(service.hooks().table_names(), hooks.table_names());
    let user = find_table("User").ok_or("the User table")?;
    let users = service
        .count_by(user, Map::new(), None, &InteractionProps::root(), false)
        .await?;
    assert_eq!(users.count, 0);

    // Without Valkey, single-node mode still publishes model events via
    // in-process Tokio broadcast (`LocalCacheBackend`), and without
    // ENCRYPTION_SECRET the key is Node's default.
    let without_valkey = EnvSource::from_pairs(
        services
            .pairs
            .iter()
            .filter(|(name, _)| !name.starts_with("VALKEY_"))
            .cloned(),
    );
    let datastores = Datastores::connect(&without_valkey, LIMIT).await?;
    let database_local = AppDatabase::new(&without_valkey, &datastores)?;
    let config = database_local.config();
    assert!(config.realtime_emitter.is_some());
    assert!(database_local.realtime_bus().is_some());
    assert_eq!(config.encryption_secret, "secret");
    assert!(config.previous_encryption_secret.is_none());

    // The hosted install bills its projects, as Node reads BILLING_ENABLED.
    let billed = services.env(&[("BILLING_ENABLED", "true")]);
    let datastores = Datastores::connect(&billed, LIMIT).await?;
    let config = AppDatabase::new(&billed, &datastores)?.config();
    assert!(config.rbac.is_billing_enabled);
    Ok(())
}

/// The incidents' hooks run on the app's own pool: an incident made through
/// the shared service starts in its project's created state, with its
/// project's next number, as Node's `IncidentService` gives it.
#[tokio::test]
async fn an_incident_made_through_the_shared_service_is_numbered_on_the_apps_pool() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let (project, created, severity) = (
        "7d1e2f30-0000-4000-8000-000000000001",
        "7d1e2f30-0000-4000-8000-000000000002",
        "7d1e2f30-0000-4000-8000-000000000003",
    );
    for statement in [
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{project}', 1, 'Acme', 'acme')"#
        ),
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ('{created}', 1, '{project}', 'Identified', 'identified', '#FF0000', 1, true, false, false)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ('{severity}', 1, '{project}', 'Major', 'major', '#FF0000', 1)"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&datastores.postgres)
            .await?;
    }
    let database = AppDatabase::new(&env, &datastores)?;
    let incident = find_table("Incident").ok_or("the Incident table")?;
    let data =
        json!({"projectId": project, "title": "Checkout is down", "incidentSeverityId": severity});
    let made = database
        .service()
        .create(
            incident,
            data.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            vec![],
        )
        .await?
        .record;
    assert_eq!(made.get("currentIncidentStateId"), Some(&json!(created)));
    assert_eq!(made.get("incidentNumber"), Some(&json!(1)));
    Ok(())
}

/// The changes it was told, in order.
#[derive(Debug, Default)]
struct Told(Mutex<Vec<AccessChange>>);

#[async_trait::async_trait]
impl AccessChangeAnnouncer for Told {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().await.push(change);
    }
}

/// What the hooks need beside the service is read once from the
/// environment, as Node reads it, with Node's defaults where nothing is set,
/// on the app's own pool and Valkey.
#[tokio::test]
async fn the_hooks_deps_are_read_from_the_env_on_the_apps_datastores() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let deps = model_hook_deps(&env, &datastores);
    assert!(!deps.billing_enabled);
    assert!(deps.postgres.is_some());
    assert_eq!(deps.dashboard_url.as_str(), "http://localhost/dashboard");
    assert!(!deps.access_changes.is_filled());
    // The cache is the app's Valkey: what a hook keeps there, the app reads.
    let key = format!("ou-app-hook-deps-{}", std::process::id());
    let cache = deps.cache.clone().ok_or("the app's Valkey")?;
    cache
        .set(&key, "kept".to_string(), Duration::from_secs(60))
        .await?;
    let valkey = datastores.cache.clone().ok_or("the test's Valkey")?;
    assert_eq!(valkey.get(&key).await?, Some("kept".to_string()));
    valkey.delete(&key).await?;

    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "oneuptime.example.com"),
    ]);
    let deps = model_hook_deps(&env, &datastores);
    assert!(deps.billing_enabled);
    assert_eq!(
        deps.dashboard_url.as_str(),
        "https://oneuptime.example.com/dashboard"
    );

    // Without Valkey, the hooks use the single-node in-process LocalCacheBackend.
    let without_valkey = EnvSource::from_pairs(
        services
            .pairs
            .iter()
            .filter(|(name, _)| !name.starts_with("VALKEY_"))
            .cloned(),
    );
    let datastores = Datastores::connect(&without_valkey, LIMIT).await?;
    let local_cache = model_hook_deps(&without_valkey, &datastores)
        .cache
        .ok_or("single-node LocalCacheBackend")?;
    local_cache
        .set(&key, "local-kept".to_string(), Duration::from_secs(60))
        .await?;
    assert_eq!(
        datastores.local_cache.get(&key).await?,
        Some("local-kept".to_string())
    );
    Ok(())
}

/// The hooks announce the access changes they make through the app's relay:
/// before it is filled a change is said in the log and dropped; once it is,
/// every clone hands each change on, and a second fill is refused.
#[tokio::test]
async fn the_hooks_announce_access_changes_through_the_apps_relay() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let relay = database.access_changes();
    assert!(!relay.is_filled());
    relay.announce(AccessChange::SessionLengthsChanged).await;
    let told = Arc::new(Told::default());
    assert!(database.access_changes().relay_to(told.clone()));
    assert!(!database
        .access_changes()
        .relay_to(Arc::new(Told::default())));
    relay.announce(AccessChange::MasterApiKeyChanged).await;
    assert_eq!(
        *told.0.lock().await,
        vec![AccessChange::MasterApiKeyChanged]
    );
    Ok(())
}

/// The composition fills the relay with its session checks' resolver when
/// it mounts the routes.
#[tokio::test]
async fn mounting_the_routes_fills_the_relay_with_the_session_checks() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let relay = composition.database.access_changes();
    assert!(!relay.is_filled());
    let (_routes, _mounts) = tokio::time::timeout(LIMIT, composition.mount()).await??;
    assert!(relay.is_filled());
    composition.gate.begin_shutdown();
    Ok(())
}

/// Creating a workflow-enabled record through the app's shared service starts
/// enabled workflows listening for it, writing `WorkflowLog` and queueing a
/// `Workflow` job on PostgreSQL's job queue.
#[tokio::test]
async fn creating_a_record_triggers_listening_workflows_on_the_apps_pool() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    ou_app::workers::ensure_queue(&datastores.postgres).await?;
    let project = "7d1e2f30-0000-4000-8000-000000000010";
    let workflow = "7d1e2f30-0000-4000-8000-000000000011";
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'WF', 'wf')"#,
    )
    .bind(project)
    .execute(&datastores.postgres)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "isArchived", "triggerId")
           VALUES ($1::uuid, 1, $2::uuid, 'On label create', 'on-label-create', true, false, 'label-on-create')"#,
    )
    .bind(workflow)
    .bind(project)
    .execute(&datastores.postgres)
    .await?;

    let database = AppDatabase::new(&env, &datastores)?;
    let label = find_table("Label").ok_or("the Label table")?;
    let data = json!({
        "projectId": project,
        "name": "Production",
        "slug": "production",
        "color": "#ff0000",
    });
    let props = InteractionProps {
        tenant_id: Some(project.to_string()),
        ..InteractionProps::root()
    };
    database
        .service()
        .create(
            label,
            data.as_object().cloned().unwrap_or_default(),
            &props,
            vec![],
        )
        .await?;

    let logs: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "workflowId"::text, "workflowStatus" FROM "WorkflowLog" WHERE "projectId" = $1::uuid"#,
    )
    .bind(project)
    .fetch_all(&datastores.postgres)
    .await?;
    assert_eq!(logs, vec![(workflow.to_string(), "Scheduled".to_string())]);

    let queue = ou_workers::PgQueueBackend::new(datastores.postgres.clone());
    let claimed = ou_workers::WorkerQueueBackend::claim_next(
        &queue,
        ou_workers::queues::QueueName::Workflow,
        "test-worker",
        std::time::Duration::from_secs(30),
    )
    .await?
    .ok_or("expected queued Workflow job")?;
    assert_eq!(claimed.payload["data"]["workflowId"], json!(workflow));
    Ok(())
}

/// `register_model_hooks` registers `ProjectAiDailyLimitsHooks` alongside
/// `ProjectHooks` so `Project` writes refuse invalid AI daily limits (`#14196`).
#[tokio::test]
async fn project_ai_daily_limits_hook_refuses_invalid_limits_via_shared_service() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[("BILLING_ENABLED", "false")]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let project_table = find_table("Project").ok_or("the Project table")?;
    let invalid = json!({
        "name": "Bad AI Limits",
        "slug": "bad-ai-limits",
        "aiDailyTokenLimit": 0,
    });
    let err = database
        .service()
        .create(
            project_table,
            invalid.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            vec![],
        )
        .await
        .err()
        .ok_or("expected zero aiDailyTokenLimit to be rejected")?;
    assert!(
        err.to_string().contains("daily AI token limit"),
        "unexpected error: {err}"
    );
    Ok(())
}
