//! The app's database layer: one `PgServiceConfig` every `PgService` is
//! built from, with every crate's model hooks, and the service the stores
//! share, on the app's own pool.

use async_trait::async_trait;
use ou_app::database::{
    model_hook_deps, register_model_hooks, register_telemetry_validation_hooks, workflow_hook_deps,
    AppDatabase, BillingProviderRelay,
};
use ou_app::datastores::Datastores;
use ou_base_api::InMemoryAuthResolver;
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, HookRegistryError,
    InteractionProps, PgHookRegistry,
};
use ou_domain_core::monitors_probes::{MonitorStatusTimelineEngine, RecordMonitorStatusInput};
use ou_domain_core::network_alert_policy_engine::UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE;
use ou_model_hooks::ModelHookDeps;
use ou_runtime::app_metrics::database::OPERATION_COUNT;
use ou_telemetry::{shared_generation_key, shared_verdict_key};
use ou_workflow::components::BaseModelStore;
use ou_workflow::{PgBaseModelStore, RunPrincipal};
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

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
    ou_ai::hooks::register_model_hooks(
        &mut each_crates,
        &ou_db_pg::server_products::ServerProductsSource::default(),
    )?;
    ou_notifications::model_hooks::register_model_hooks(&mut each_crates)?;
    ou_domain_core::hooks::register_model_hooks(&mut each_crates)?;
    ou_domain_core::network_sites::register_network_hooks(&mut each_crates)?;
    ou_domain_core::network_rules::register_network_rule_hooks(&mut each_crates)?;
    ou_domain_core::infra_hooks::register_infra_hooks(&mut each_crates, None)?;
    ou_domain_core::probe_work_hooks::register_probe_work_hooks(&mut each_crates, None)?;
    ou_domain_platform::network_address_names::register_network_address_name_hooks(
        &mut each_crates,
    )?;
    ou_domain_platform::public_form::register_form_template_hooks(&mut each_crates)?;
    each_crates.register_additional(
        "Monitor",
        Arc::new(ou_domain_core::monitor_lifecycle::MonitorLifecycleHooks::default()),
    )?;
    ou_workflow::hooks::register_model_hooks(&mut each_crates, &workflow)?;
    ou_domain_platform::security_data_hooks::register_model_hooks(
        &mut each_crates,
        &ou_domain_platform::security_data_hooks::SecurityDataHookDeps::default(),
    )?;
    ou_domain_security::register_model_hooks(
        &mut each_crates,
        None,
        Arc::new(ou_db_pg::NoopWorkspaceMessaging),
    )?;
    ou_auth::sso_hooks::register_sso_model_hooks(&mut each_crates)?;
    ou_auth::sso_provider_writes::register_sign_in_rule_announcements(
        &mut each_crates,
        &AccessChangeRelay::new(),
    )?;
    ou_auth::session_audit::register_session_audit_hooks(&mut each_crates)?;
    register_telemetry_validation_hooks(&mut each_crates, None)?;
    ou_ingest::host_collector::register_model_hooks(&mut each_crates)?;
    assert_eq!(app.table_names(), each_crates.table_names());
    // The incidents', the on-call policies', the AI models', the chat links',
    // the files', projects' and saved views' and the workflow variables' hooks
    // are Node's too: a person's AI conversations and runs' events are theirs,
    // a chat link is read only as signing in wrote it, and a person's saved
    // views are theirs but those shared with the project. Creating a security playbook run
    // starts one, as Node's service did: a playbook runs on a case once at a time.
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
        "ExternalMcpServer",
        "ExternalMcpToolReadOnlyMark",
        "WorkspaceUserAuthToken",
        "File",
        "Project",
        "TableView",
        "WorkflowVariable",
        "SecurityBlock",
        "SecurityAutomaticResponsePolicy",
        "ProjectSSO",
        "ProjectOIDC",
        "GlobalSSO",
        "GlobalOIDC",
        "GlobalSSOProject",
        "GlobalOIDCProject",
        "StatusPageSSO",
        "StatusPageOIDC",
        "LogScrubRule",
        "TraceScrubRule",
        "LogDropFilter",
        "TraceDropFilter",
        "LogPipelineProcessor",
        "MetricPipelineRule",
        "MetricRecordingRule",
        "Service",
        "Host",
        "HostCollectorConfig",
        "KubernetesCluster",
        "NetworkSite",
        "NetworkDevice",
        "NetworkAlertPolicy",
        "NetworkDeviceDiscoveryScan",
        "NetworkDeviceLabelRule",
        "NetworkDeviceOwnerRule",
        "NetworkDeviceNamingRule",
        "NetworkSiteAssignmentRule",
        "NetworkTopologySuppression",
        "NetworkSiteStatusTimeline",
        "VMwareHealthSetting",
        "VMwareHealthRuleOverride",
        "VMwareVCenter",
        "VMwareVCenterConnectionTest",
        "HostConnectionTest",
        "HostCredentialProfile",
        "OpenStackCloud",
        "OpenStackCloudCheck",
        "OpenStackCloudConnectionTest",
        "StorageArrayConnection",
        "StorageArrayConnectionTest",
        "XcpNgConnection",
        "XcpNgConnectionTest",
        "HostLogSession",
        "NetworkDeviceDiagnostic",
        "PacketCapture",
        "NetworkDeviceLink",
        "NetworkEndpoint",
        "NetworkDeviceAutoImportRule",
        "NetworkAddressName",
        "VideoCallConnection",
        "IncidentVideoCall",
        "AlertVideoCall",
        "SecurityPlaybookRun",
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

/// Jobs write queries of their own, on the app's pool: the metrics count them as they count a
/// service's.
#[tokio::test]
async fn a_query_that_a_job_writes_itself_is_counted() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let datastores = Datastores::connect(&services.env(&[]), LIMIT).await?;
    // What nothing else here asks.
    let counted = |outcome: &str| {
        OPERATION_COUNT.sum_of(&[
            ("db.system.name", "postgresql"),
            ("db.operation.name", "SHOW"),
            ("db.pool.role", "primary"),
            ("outcome", outcome),
        ])
    };
    sqlx::query("SHOW server_version")
        .execute(&datastores.postgres)
        .await?;
    assert_eq!((counted("success"), counted("error")), (1.0, 0.0));
    let refused = sqlx::query("SHOW no_such_setting")
        .execute(&datastores.postgres)
        .await;
    assert!(refused.is_err());
    assert_eq!((counted("success"), counted("error")), (1.0, 1.0));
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
    assert!(database.workspace_messaging().is_filled());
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
    // An update that marks a domain as verified has its TXT record looked up.
    assert!(deps.domain_txt_records.is_some());
    // The cache is the app's Valkey: what a hook keeps there, the app reads.
    let key = format!("ou-app-hook-deps-{}", std::process::id());
    let cache = deps.cache.clone().ok_or("the app's Valkey")?;
    cache
        .set(&key, "kept".to_string(), Duration::from_secs(60))
        .await?;
    let valkey = datastores.cache.clone().ok_or("the test's Valkey")?;
    assert_eq!(valkey.get(&key).await?, Some("kept".to_string()));
    valkey.delete(&key).await?;
    // Whether the server can send email is asked of its settings as they are now.
    let server_email = deps.server_email.clone().ok_or("the server's email")?;
    assert!(!server_email.can_send_email().await);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort",
             "smtpFromEmail", "smtpFromName")
           VALUES ($1, 1, 'Custom SMTP', 'smtp.test.local', 587, 'alerts@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
             "smtpHost" = EXCLUDED."smtpHost", "smtpPort" = EXCLUDED."smtpPort",
             "smtpFromEmail" = EXCLUDED."smtpFromEmail", "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(&datastores.postgres)
    .await?;
    assert!(server_email.can_send_email().await);

    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "oneuptime.example.com"),
    ]);
    let deps = model_hook_deps(&env, &datastores);
    assert!(deps.billing_enabled);
    // OneUptime Cloud always can, so nobody is asked there.
    assert!(deps.server_email.is_none());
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

/// A check that puts a monitor in another status starts the workflows that hear of the monitor,
/// and hands them the new status just as a person's change of it does (#17554). Fields to watch
/// are heard as they are stored: as text, or by the name the old list had for the status.
#[tokio::test]
async fn a_status_a_check_changes_reaches_workflows_as_a_persons_change_does() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let secret = concat!("workflow-runs-", "encryption-0123456789");
    let composition = composition(&services, &[("ENCRYPTION_SECRET", secret)]).await?;
    let pool = &composition.datastores.postgres;
    ou_app::workers::ensure_queue(pool).await?;
    let [project, up, down, monitor] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    for (id, name, is_up) in [(up, "Operational", true), (down, "Offline", false)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, $3, '#22c55e', $4, $5, NOT $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(if is_up { 1 } else { 2 })
        .bind(is_up)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Shop', 'shop', 'Manual', $3)"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(up)
    .execute(pool)
    .await?;
    for (name, trigger, arguments) in [
        ("any change", "monitor-on-update", json!({})),
        ("new or changed", "monitor-on-create-or-update", json!({})),
        ("new event", "monitor-status-timeline-on-create", json!({})),
        (
            "the status",
            "monitor-on-update",
            json!({ "listen-on": { "currentMonitorStatus": true } }),
        ),
        (
            "the name",
            "monitor-on-update",
            json!({ "listen-on": r#"{"name":true}"# }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
                   "isArchived", "triggerId", "triggerArguments")
               VALUES (gen_random_uuid(), 1, $1, $2, $2, true, false, $3, $4)"#,
        )
        .bind(project)
        .bind(name)
        .bind(trigger)
        .bind(arguments)
        .execute(pool)
        .await?;
    }
    // The runs since the last look: the workflow, and what it was handed.
    let runs = async || {
        let runs: Vec<(String, String)> = sqlx::query_as(
            r#"WITH "gone" AS (DELETE FROM "WorkflowLog" RETURNING "workflowId", "triggerValues")
               SELECT "name", "triggerValues" FROM "gone"
               JOIN "Workflow" ON "Workflow"."_id" = "workflowId" ORDER BY "name""#,
        )
        .fetch_all(pool)
        .await?;
        let read = |(name, values): (String, String)| -> TestResult<(String, Value)> {
            let values = ou_crypto::decrypt_strict(&values, secret)
                .ok_or("not encrypted with this secret")?;
            Ok((name, serde_json::from_str(&values)?))
        };
        runs.into_iter().map(read).collect::<TestResult<Vec<_>>>()
    };
    let changed_to = |status: Uuid| {
        let status = json!({ "_type": "ObjectID", "value": status });
        let changed = json!({ "currentMonitorStatusId": status });
        let data = json!({ "_id": monitor, "miscData": { "updatedFields": changed } });
        [
            ("any change", json!({ "data": data })),
            (
                "new or changed",
                json!({ "data": data, "what-happened": "updated" }),
            ),
            ("the status", json!({ "data": data })),
        ]
        .map(|(name, values)| (name.to_string(), values))
    };

    let state = ou_app::core_domain::state(
        &composition.config,
        &composition.env,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        Arc::new(InMemoryAuthResolver::new("a made-up secret")),
        composition.datastores.app_cache(),
    );
    let offline = RecordMonitorStatusInput {
        project_id: project.to_string(),
        monitor_id: monitor.to_string(),
        monitor_status_id: down.to_string(),
        starts_at_ms: chrono::Utc::now().timestamp_millis() - 60_000,
        ..RecordMonitorStatusInput::default()
    };
    let event = MonitorStatusTimelineEngine::record_status_change(&state, offline.clone()).await?;
    let (of_the_event, of_the_monitor): (Vec<_>, Vec<_>) = runs()
        .await?
        .into_iter()
        .partition(|(name, _)| name == "new event");
    assert_eq!(of_the_monitor, changed_to(down));
    let new_event = json!({ "data": { "_id": event.id } });
    assert_eq!(of_the_event, [("new event".to_string(), new_event)]);

    // An event that only says that monitoring was switched off starts none.
    let switched_off = RecordMonitorStatusInput {
        is_monitoring_off: true,
        starts_at_ms: offline.starts_at_ms + 1_000,
        ..offline
    };
    MonitorStatusTimelineEngine::record_status_change(&state, switched_off).await?;
    assert!(runs().await?.is_empty());

    let person = InteractionProps {
        tenant_id: Some(project.to_string()),
        ..InteractionProps::root()
    };
    let monitors = find_table("Monitor").ok_or("the Monitor table")?;
    let change = Map::from_iter([("currentMonitorStatusId".to_string(), json!(up))]);
    let records = composition.database.service();
    records
        .update_one_by_id(monitors, monitor, change, None, &person)
        .await?;
    let mut of_the_monitor = runs().await?;
    of_the_monitor.retain(|(name, _)| name != "new event");
    assert_eq!(of_the_monitor, changed_to(up));
    Ok(())
}

/// A workflow deletes an incident's states as the state timeline's hooks have it: by a query, all
/// but the current one; by its ID, the current one too, and the one before is current again, but
/// never the only one (#17238).
#[tokio::test]
async fn a_workflow_deletes_an_incidents_states_by_the_timelines_own_rules() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let pool = &datastores.postgres;
    ou_app::workers::ensure_queue(pool).await?;
    let id = |number: u32| format!("7d1e2f30-0000-4000-8000-0000000001{number:02}");
    let (project, severity) = (id(1), id(2));
    // Created, Acknowledged and Resolved, and an incident that went through all three, twice.
    let states = [id(11), id(12), id(13)];
    let incidents = [id(21), id(22)];
    let rows = [[id(31), id(32), id(33)], [id(41), id(42), id(43)]];
    let mut statements = vec![
        format!(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ('{project}', 1, 'Acme', 'acme')"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order") VALUES ('{severity}', 1, '{project}', 'Major', 'major', '#FF0000', 1)"#
        ),
    ];
    for (order, (state, flag)) in states
        .iter()
        .zip(["isCreatedState", "isAcknowledgedState", "isResolvedState"])
        .enumerate()
    {
        statements.push(format!(
            r##"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order", "{flag}") VALUES ('{state}', 1, '{project}', '{flag}', '{state}', '#00FF00', {order}, true)"##
        ));
    }
    for (incident, rows) in incidents.iter().zip(&rows) {
        statements.push(format!(
            r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId") VALUES ('{incident}', 1, '{project}', 'Checkout is down', '{incident}', '{}', '{severity}')"#,
            states[2]
        ));
        for (hour, (row, state)) in rows.iter().zip(&states).enumerate() {
            let ends = if hour < 2 {
                format!("'2026-01-01T0{}:00:00Z'", hour + 1)
            } else {
                "NULL".to_string()
            };
            statements.push(format!(
                r#"INSERT INTO "IncidentStateTimeline" (_id, version, "projectId", "incidentId", "incidentStateId", "startsAt", "endsAt", "createdAt") VALUES ('{row}', 1, '{project}', '{incident}', '{state}', '2026-01-01T0{hour}:00:00Z', {ends}, '2026-01-01T0{hour}:00:00Z')"#
            ));
        }
    }
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(pool)
            .await?;
    }

    let database = AppDatabase::new(&env, &datastores)?;
    let store = PgBaseModelStore::new(pool.clone(), database.service());
    let run = RunPrincipal {
        project_id: project.clone(),
        workflow_id: id(51),
        ..RunPrincipal::default()
    };
    let delete = |query: Value| {
        let query = query.as_object().cloned().unwrap_or_default();
        let (store, run) = (&store, &run);
        async move {
            let deleted = store.delete_many("IncidentStateTimeline", run, &query, 0, 10);
            deleted.await
        }
    };
    // Each incident's current state, and the rows left of its timeline that are still open.
    let left = |incident: String| async move {
        let state: Uuid = sqlx::query_scalar(
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE _id = $1::uuid"#,
        )
        .bind(&incident)
        .fetch_one(pool)
        .await?;
        let rows: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT _id, "endsAt" IS NULL FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid ORDER BY "startsAt""#,
        )
        .bind(&incident)
        .fetch_all(pool)
        .await?;
        let rows = rows.iter().map(|(id, open)| (id.to_string(), *open));
        Ok::<_, sqlx::Error>((state.to_string(), rows.collect::<Vec<_>>()))
    };

    let [resolved, reopened] = incidents;
    let only = vec![(rows[0][2].clone(), true)];
    assert_eq!(delete(json!({ "incidentId": resolved })).await?, 2);
    let after = left(resolved.clone()).await?;
    assert_eq!(after, (states[2].clone(), only.clone()));
    let refused = delete(json!({ "_id": rows[0][2] })).await;
    assert_eq!(
        refused.map_err(|refused| refused.to_string()),
        Err("The incident's only state can't be deleted: an incident always has a state. To change it, add a new state.".to_string())
    );
    assert_eq!(left(resolved).await?, (states[2].clone(), only));

    assert_eq!(delete(json!({ "_id": rows[1][2] })).await?, 1);
    let acknowledged = vec![(rows[1][0].clone(), false), (rows[1][1].clone(), true)];
    let after = left(reopened).await?;
    assert_eq!(after, (states[1].clone(), acknowledged));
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

#[derive(Debug)]
struct MockAppBillingProvider {
    has_methods: AtomicBool,
    has_method_calls: AtomicUsize,
    created_customers: SyncMutex<Vec<String>>,
    cancelled_subscriptions: SyncMutex<Vec<String>>,
}

impl MockAppBillingProvider {
    fn new(has_methods: bool) -> Self {
        Self {
            has_methods: AtomicBool::new(has_methods),
            has_method_calls: AtomicUsize::new(0),
            created_customers: SyncMutex::new(Vec::new()),
            cancelled_subscriptions: SyncMutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl BillingProvider for MockAppBillingProvider {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        let mut guard = self.created_customers.lock();
        let next = guard.len() + 1;
        guard.push(customer.id.to_string());
        Ok(format!("cus_app_{next}"))
    }

    async fn subscribe_to_plan(
        &self,
        _request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Ok(PlanSubscription {
            subscription_id: "sub_app_flat".to_string(),
            metered_subscription_id: "sub_app_metered".to_string(),
            trial_ends_at: None,
        })
    }

    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        Ok(promo_code == "VALID")
    }

    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.cancelled_subscriptions
            .lock()
            .push(subscription_id.to_string());
        Ok(())
    }

    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(42)
    }

    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        self.has_method_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.has_methods.load(Ordering::SeqCst))
    }

    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

/// `BillingProviderRelay` returns `BillingError::NotEnabled` until installed,
/// and delegates every call to the installed provider once wired.
#[tokio::test]
async fn billing_provider_relay_refuses_until_wired_then_delegates() -> TestResult {
    let relay = BillingProviderRelay::new();
    assert_eq!(
        relay.get_customer_balance("cus_1").await,
        Err(BillingError::NotEnabled)
    );
    assert_eq!(
        relay.has_payment_methods("cus_1").await,
        Err(BillingError::NotEnabled)
    );
    assert_eq!(
        relay.is_promo_code_valid("VALID").await,
        Err(BillingError::NotEnabled)
    );

    let mock = Arc::new(MockAppBillingProvider::new(true));
    relay.set(Arc::clone(&mock) as Arc<dyn BillingProvider>);
    assert_eq!(relay.get_customer_balance("cus_1").await, Ok(42));
    assert_eq!(relay.has_payment_methods("cus_1").await, Ok(true));
    assert_eq!(relay.is_promo_code_valid("VALID").await, Ok(true));
    assert_eq!(relay.is_promo_code_valid("NOPE").await, Ok(false));
    Ok(())
}

/// With `BILLING_ENABLED=true`, `AppDatabase` wires `BillingProviderRelay` into
/// `ProjectHooks` (create/delete lifecycle) and registers PAYG `402 PaymentRequired`
/// CRUD gates on `TelemetryIngestionKey` and non-`Manual` `Monitor` rows.
#[tokio::test]
async fn app_database_enforces_payg_crud_gates_and_project_billing_lifecycle() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_app_db"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
    ]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let mock = Arc::new(MockAppBillingProvider::new(false));
    database.set_billing_provider(Arc::clone(&mock) as Arc<dyn BillingProvider>);

    let svc = database.service();
    let project_table = find_table("Project").ok_or("Project table")?;
    let key_table = find_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey table")?;
    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;

    // 1. Create a Free project through AppDatabase -> provisions Stripe customer/subscriptions
    //    and seeds default operational MonitorStatus rows.
    let free_project = svc
        .create(
            project_table,
            json!({
                "name": "Free Payg Co",
                "paymentProviderPlanId": "price_free_m",
                "createdOwnerEmail": "owner@free.test"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let free_pid = free_project
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("free project _id")?;
    assert_eq!(
        free_project.get("planName").and_then(Value::as_str),
        Some("Free")
    );
    assert_eq!(
        free_project
            .get("paymentProviderCustomerId")
            .and_then(Value::as_str),
        Some("cus_app_1")
    );

    let tenant_props = InteractionProps {
        tenant_id: Some(free_pid.clone()),
        ..InteractionProps::root()
    };

    // 2. Without a payment method on file:
    //    - TelemetryIngestionKey create -> 402 PaymentRequired ("Add a payment method...")
    let key_err = svc
        .create(
            key_table,
            json!({
                "projectId": free_pid,
                "name": "Blocked Key",
                "keyType": "Server"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &tenant_props,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected PaymentRequired on TelemetryIngestionKey create")?;
    assert!(
        matches!(&key_err, DbError::PaymentRequired(msg) if msg.contains("Add a payment method")),
        "unexpected error: {key_err:?}"
    );

    //    - Active (API) Monitor create -> 402 PaymentRequired
    let api_mon_err = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Blocked API Monitor",
                "monitorType": "API"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &tenant_props,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected PaymentRequired on API Monitor create")?;
    assert!(
        matches!(&api_mon_err, DbError::PaymentRequired(msg) if msg.contains("Add a payment method")),
        "unexpected error: {api_mon_err:?}"
    );

    //    - Manual Monitor create -> allowed on Free plan without a card!
    let manual_mon = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Free Manual Monitor",
                "monitorType": "Manual"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &tenant_props,
            Vec::new(),
        )
        .await?
        .record;
    let manual_mon_id = Uuid::parse_str(
        manual_mon
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("manual monitor _id")?
            .as_str(),
    )?;

    //    - Unarchiving a Manual monitor stays allowed; switching it to API is refused with 402!
    svc.update_one_by_id(
        monitor_table,
        manual_mon_id,
        json!({ "isArchived": false })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        None,
        &tenant_props,
    )
    .await?;
    let mon_upgrade_err = svc
        .update_one_by_id(
            monitor_table,
            manual_mon_id,
            json!({ "monitorType": "API" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            &tenant_props,
        )
        .await
        .err()
        .ok_or("expected PaymentRequired when changing Manual monitor to API")?;
    assert!(matches!(mon_upgrade_err, DbError::PaymentRequired(_)));

    //    - Enabling a previously disabled TelemetryIngestionKey is refused with 402!
    let mut seed_props = tenant_props.clone();
    seed_props.ignore_hooks = true;
    let disabled_key = svc
        .create(
            key_table,
            json!({
                "projectId": free_pid,
                "name": "Disabled Key",
                "secretKey": Uuid::new_v4().to_string(),
                "keyType": "Server",
                "isEnabled": false
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &seed_props,
            Vec::new(),
        )
        .await?
        .record;
    let disabled_key_id = Uuid::parse_str(
        disabled_key
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("disabled key _id")?
            .as_str(),
    )?;
    let enable_key_err = svc
        .update_one_by_id(
            key_table,
            disabled_key_id,
            json!({ "isEnabled": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            &tenant_props,
        )
        .await
        .err()
        .ok_or("expected PaymentRequired when enabling TelemetryIngestionKey")?;
    assert!(matches!(enable_key_err, DbError::PaymentRequired(_)));

    // 3. Adding a payment method unblocks TelemetryIngestionKey and active Monitor CRUD
    //    immediately even though denial caches were just populated (require_live)!
    mock.has_methods.store(true, Ordering::SeqCst);
    svc.create(
        key_table,
        json!({
            "projectId": free_pid,
            "name": "Unblocked Key",
            "keyType": "Server"
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &tenant_props,
        Vec::new(),
    )
    .await?;
    svc.update_one_by_id(
        key_table,
        disabled_key_id,
        json!({ "isEnabled": true })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        None,
        &tenant_props,
    )
    .await?;
    svc.create(
        monitor_table,
        json!({
            "projectId": free_pid,
            "name": "Unblocked API Monitor",
            "monitorType": "API"
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &tenant_props,
        Vec::new(),
    )
    .await?;
    svc.update_one_by_id(
        monitor_table,
        manual_mon_id,
        json!({ "monitorType": "API" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        None,
        &tenant_props,
    )
    .await?;

    // 4. Paid Growth project without card is admitted without querying has_payment_methods.
    mock.has_methods.store(false, Ordering::SeqCst);
    let calls_before_growth = mock.has_method_calls.load(Ordering::SeqCst);
    let growth_project = svc
        .create(
            project_table,
            json!({
                "name": "Growth Co",
                "paymentProviderPlanId": "price_growth_m",
                "createdOwnerEmail": "owner@growth.test"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let growth_pid = growth_project
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("growth project _id")?;
    let growth_props = InteractionProps {
        tenant_id: Some(growth_pid.clone()),
        ..InteractionProps::root()
    };
    svc.create(
        key_table,
        json!({
            "projectId": growth_pid,
            "name": "Growth Key",
            "keyType": "Server"
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &growth_props,
        Vec::new(),
    )
    .await?;
    assert_eq!(
        mock.has_method_calls.load(Ordering::SeqCst),
        calls_before_growth
    );

    // 5. Deleting the Free project cancels both flat-fee and metered subscriptions!
    let free_uuid = Uuid::parse_str(&free_pid)?;
    svc.delete_one_by_id(project_table, free_uuid, false, &InteractionProps::root())
        .await?;
    assert_eq!(
        mock.cancelled_subscriptions.lock().clone(),
        vec!["sub_app_flat".to_string(), "sub_app_metered".to_string()]
    );

    // Cleanup shared Valkey keys created by this test.
    let cache = datastores.cache_backend();
    for pid in [free_pid, growth_pid] {
        let _ = cache.delete(&shared_verdict_key(&pid)).await;
        let _ = cache.delete(&shared_generation_key(&pid)).await;
    }
    Ok(())
}

/// Regression test for `#14670`: on a billed server, non-`Manual` monitor creates and type-change
/// updates enforce:
/// - unpaid subscription refusal (`UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE`);
/// - Free plan active monitor limit (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`), while `Manual`
///   monitors remain unlimited and enabling/unarchiving an already active monitor stays allowed;
/// - reseller/project `activeMonitorsLimit` on paid plans;
/// - concurrent creates at `limit - 1` serialized under Postgres's `project-limit:active-monitors`
///   advisory lock so only one succeeds.
#[tokio::test]
async fn app_database_enforces_monitor_unpaid_and_active_monitor_limits_under_lock() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_app_db"),
        ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "2"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
    ]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let mock = Arc::new(MockAppBillingProvider::new(true));
    database.set_billing_provider(Arc::clone(&mock) as Arc<dyn BillingProvider>);

    let svc = database.service();
    let project_table = find_table("Project").ok_or("Project table")?;
    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;

    let create_project = |name: &str, plan_id: &str| {
        let svc = Arc::clone(&svc);
        let name = name.to_string();
        let plan_id = plan_id.to_string();
        async move {
            let row = svc
                .create(
                    project_table,
                    json!({
                        "name": name,
                        "paymentProviderPlanId": plan_id,
                        "createdOwnerEmail": "owner@limits.test"
                    })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                    &InteractionProps::root(),
                    Vec::new(),
                )
                .await?
                .record;
            let pid = row
                .get("_id")
                .and_then(ou_db_pg::relation_id::read)
                .ok_or_else(|| "project _id".to_string())?;
            Ok::<String, Box<dyn std::error::Error + Send + Sync>>(pid)
        }
    };

    let free_pid = create_project("Free Limit Co", "price_free_m").await?;
    let free_uuid = Uuid::parse_str(&free_pid)?;
    let free_props = InteractionProps {
        tenant_id: Some(free_pid.clone()),
        ..InteractionProps::root()
    };

    // 1. Unpaid subscription refuses active monitor create with Node's exact message,
    //    while Manual monitor create is still allowed.
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid' WHERE "_id" = $1"#,
    )
    .bind(free_uuid)
    .execute(&datastores.postgres)
    .await?;

    let unpaid_err = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Unpaid API Monitor",
                "monitorType": "API"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &free_props,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected BadData when subscription is unpaid")?;
    assert!(
        matches!(&unpaid_err, DbError::BadData(msg) if msg == UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE),
        "unexpected unpaid error: {unpaid_err:?}"
    );

    let manual_while_unpaid = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Manual While Unpaid",
                "monitorType": "Manual"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &free_props,
            Vec::new(),
        )
        .await?
        .record;
    let manual_id = Uuid::parse_str(
        manual_while_unpaid
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("manual _id")?
            .as_str(),
    )?;

    // Metered subscription canceled also counts as unpaid.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderSubscriptionStatus" = 'active',
               "paymentProviderMeteredSubscriptionStatus" = 'canceled'
           WHERE "_id" = $1"#,
    )
    .bind(free_uuid)
    .execute(&datastores.postgres)
    .await?;
    let metered_unpaid_err = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Metered Unpaid Monitor",
                "monitorType": "API"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &free_props,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected BadData when metered subscription is canceled")?;
    assert!(
        matches!(&metered_unpaid_err, DbError::BadData(msg) if msg == UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE),
        "unexpected metered unpaid error: {metered_unpaid_err:?}"
    );

    // Restore both subscription statuses to active.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderMeteredSubscriptionStatus" = 'active'
           WHERE "_id" = $1"#,
    )
    .bind(free_uuid)
    .execute(&datastores.postgres)
    .await?;

    // 2. Free plan limit = 2: first active monitor succeeds; then two concurrent active creates
    //    race for the single remaining slot — advisory lock lets exactly one succeed.
    let first_api = svc
        .create(
            monitor_table,
            json!({
                "projectId": free_pid,
                "name": "Active Monitor 1",
                "monitorType": "API"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &free_props,
            Vec::new(),
        )
        .await?
        .record;
    let first_api_id = Uuid::parse_str(
        first_api
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("first api monitor _id")?
            .as_str(),
    )?;

    let create_racer = |name: &'static str| {
        let svc = Arc::clone(&svc);
        let pid = free_pid.clone();
        let props = free_props.clone();
        async move {
            svc.create(
                monitor_table,
                json!({
                    "projectId": pid,
                    "name": name,
                    "monitorType": "API"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                &props,
                Vec::new(),
            )
            .await
        }
    };
    let (r1, r2) = tokio::join!(
        create_racer("Race Monitor A"),
        create_racer("Race Monitor B")
    );
    let results = [r1, r2];
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let refused_msgs: Vec<String> = results
        .iter()
        .filter_map(|r| match r {
            Err(DbError::BadData(msg)) => Some(msg.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ok_count, 1,
        "exactly one concurrent create at limit-1 must pass"
    );
    assert_eq!(
        refused_msgs.len(),
        1,
        "second concurrent create must be refused with BadData"
    );
    assert_eq!(
        refused_msgs[0],
        "This project has reached the Free plan's limit of 2 active monitors, so no more can be added. Upgrade the plan in Project Settings > Billing and Invoices > Billing to add more. Manual monitors do not count towards the limit; monitors that are turned off or archived do."
    );
    let active_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
    )
    .bind(free_uuid)
    .fetch_one(&datastores.postgres)
    .await?;
    assert_eq!(active_count, 2);

    // 3. At the limit:
    //    - Another Manual monitor succeeds.
    svc.create(
        monitor_table,
        json!({
            "projectId": free_pid,
            "name": "Manual At Limit",
            "monitorType": "Manual"
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &free_props,
        Vec::new(),
    )
    .await?;

    //    - Re-enabling or unarchiving an already active monitor stays allowed.
    svc.update_one_by_id(
        monitor_table,
        first_api_id,
        json!({ "disableActiveMonitoring": false, "isArchived": false })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        None,
        &free_props,
    )
    .await?;

    //    - Converting a Manual monitor to API is refused with the active monitor limit message.
    let convert_err = svc
        .update_one_by_id(
            monitor_table,
            manual_id,
            json!({ "monitorType": "API" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            &free_props,
        )
        .await
        .err()
        .ok_or("expected BadData when converting Manual monitor to API at Free plan limit")?;
    assert!(
        matches!(&convert_err, DbError::BadData(msg) if msg == "This project has reached the Free plan's limit of 2 active monitors, so no more can be added. Upgrade the plan in Project Settings > Billing and Invoices > Billing to add more. Manual monitors do not count towards the limit; monitors that are turned off or archived do."),
        "unexpected convert error: {convert_err:?}"
    );

    // 4. Paid Growth project with reseller `activeMonitorsLimit = 1` refuses 2nd active monitor
    //    with the plan-limit wording.
    let growth_pid = create_project("Reseller Growth Co", "price_growth_m").await?;
    let growth_uuid = Uuid::parse_str(&growth_pid)?;
    let growth_props = InteractionProps {
        tenant_id: Some(growth_pid.clone()),
        ..InteractionProps::root()
    };
    sqlx::query(r#"UPDATE "Project" SET "activeMonitorsLimit" = 1 WHERE "_id" = $1"#)
        .bind(growth_uuid)
        .execute(&datastores.postgres)
        .await?;
    svc.create(
        monitor_table,
        json!({
            "projectId": growth_pid,
            "name": "Reseller Monitor 1",
            "monitorType": "API"
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &growth_props,
        Vec::new(),
    )
    .await?;
    let reseller_err = svc
        .create(
            monitor_table,
            json!({
                "projectId": growth_pid,
                "name": "Reseller Monitor 2",
                "monitorType": "API"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &growth_props,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected BadData at project activeMonitorsLimit")?;
    assert!(
        matches!(&reseller_err, DbError::BadData(msg) if msg == "This project has reached its plan's limit of 1 active monitor, so no more can be added. Delete monitors you no longer need, or change the plan in Project Settings > Billing and Invoices > Billing. Manual monitors do not count towards the limit; monitors that are turned off or archived do."),
        "unexpected reseller limit error: {reseller_err:?}"
    );

    // Cleanup shared Valkey keys created by this test.
    let cache = datastores.cache_backend();
    for pid in [free_pid, growth_pid] {
        let _ = cache.delete(&shared_verdict_key(&pid)).await;
        let _ = cache.delete(&shared_generation_key(&pid)).await;
    }
    Ok(())
}

/// Verifies Wave 3 database wiring:
/// - `PgService::with_access_changes` emits `AccessChange::ProjectUsageChanged`
///   when the first record of a switchable product (`IoTFleet`) is created (`#14486` #8).
/// - Telemetry validation hooks reject invalid scrub rules, drop filters,
///   Grok processors, metric recording rule names, and retention overrides (`#14435`/`#14439`).
#[tokio::test]
async fn pg_service_with_access_changes_announces_project_usage_and_validates_telemetry_rules(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let told = Arc::new(Told::default());
    database
        .access_changes()
        .relay_to(Arc::clone(&told) as Arc<dyn AccessChangeAnnouncer>);
    let svc = database.service();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Usage Project', $2)"#,
    )
    .bind(project_id)
    .bind(format!("usage-proj-{}", project_id.simple()))
    .execute(&datastores.postgres)
    .await?;

    let props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::root()
    };

    // 1. First IoTFleet row announces ProjectUsageChanged; second row does not.
    let fleet_table = find_table("IoTFleet").ok_or("IoTFleet table")?;
    svc.create(
        fleet_table,
        json!({
            "projectId": project_id.to_string(),
            "name": "First Fleet",
            "slug": format!("first-fleet-{}", Uuid::new_v4().simple()),
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &props,
        Vec::new(),
    )
    .await?;
    let after_first: Vec<AccessChange> = told.0.lock().await.clone();
    assert_eq!(
        after_first
            .iter()
            .filter(|c| matches!(
                c,
                AccessChange::ProjectUsageChanged { project_id: pid } if pid == &project_id.to_string()
            ))
            .count(),
        1,
        "expected exactly one ProjectUsageChanged on first IoTFleet: {after_first:?}"
    );

    svc.create(
        fleet_table,
        json!({
            "projectId": project_id.to_string(),
            "name": "Second Fleet",
            "slug": format!("second-fleet-{}", Uuid::new_v4().simple()),
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        &props,
        Vec::new(),
    )
    .await?;
    let after_second: Vec<AccessChange> = told.0.lock().await.clone();
    assert_eq!(
        after_second
            .iter()
            .filter(|c| matches!(c, AccessChange::ProjectUsageChanged { .. }))
            .count(),
        1,
        "second IoTFleet must not re-emit ProjectUsageChanged: {after_second:?}"
    );

    // 2. Invalid telemetry validation inputs are refused with DbError::BadData.
    let log_scrub = find_table("LogScrubRule").ok_or("LogScrubRule table")?;
    let bad_scrub = svc
        .create(
            log_scrub,
            json!({
                "projectId": project_id.to_string(),
                "name": "Bad Regex",
                "patternType": "custom",
                "customRegex": "[unclosed",
                "scrubAction": "mask",
                "fieldsToScrub": "body",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &props,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(bad_scrub, Err(DbError::BadData(_))),
        "expected BadData for invalid LogScrubRule regex, got {bad_scrub:?}"
    );

    let log_drop = find_table("LogDropFilter").ok_or("LogDropFilter table")?;
    let bad_drop = svc
        .create(
            log_drop,
            json!({
                "projectId": project_id.to_string(),
                "name": "Bad Drop",
                "filterQuery": "(severity == 'error'",
                "action": "drop",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &props,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(bad_drop, Err(DbError::BadData(_))),
        "expected BadData for invalid LogDropFilter query, got {bad_drop:?}"
    );

    // A metric may have any name: one with spaces is a rule's too.
    let recording = find_table("MetricRecordingRule").ok_or("MetricRecordingRule table")?;
    let spaced = svc
        .create(
            recording,
            json!({
                "projectId": project_id.to_string(),
                "name": "Orders",
                "outputMetricName": "Orders per minute",
                "definition": {},
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &props,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        spaced.record["outputMetricName"],
        json!("Orders per minute")
    );

    // All three kinds of recording rule write into the metric store: none writes a metric of
    // OneUptime's own, none is emptied, and a name made for one is not another rule's.
    for (index, table) in [
        "MetricRecordingRule",
        "LogRecordingRule",
        "TraceRecordingRule",
    ]
    .into_iter()
    .enumerate()
    {
        let rule_table = find_table(table).ok_or("a recording rule table")?;
        let definition = json!({
            "aggregationType": "Count",
            "sources": [{ "alias": "A", "metricName": "cpu", "aggregationType": "Count" }],
            "expression": "A",
        });
        let row = |fields: Value| {
            let mut row = fields.as_object().cloned().unwrap_or_default();
            row.insert("projectId".to_string(), json!(project_id.to_string()));
            row.insert("name".to_string(), json!("Error rate"));
            row.insert("definition".to_string(), definition.clone());
            row
        };
        for reserved in [
            "oneuptime.telemetry.usage.bytes",
            "OneUptime.Kubernetes.Cost.Total",
        ] {
            let refused = svc
                .create(
                    rule_table,
                    row(json!({ "outputMetricName": reserved })),
                    &props,
                    Vec::new(),
                )
                .await;
            assert!(
                matches!(refused, Err(DbError::BadData(_))),
                "{table} {reserved}: {refused:?}"
            );
        }
        let made = svc
            .create(rule_table, row(json!({})), &props, Vec::new())
            .await?
            .record;
        let expected = match index {
            0 => "error_rate".to_string(),
            other => format!("error_rate_{}", other + 1),
        };
        assert_eq!(made["outputMetricName"], json!(expected), "{table}");
        let id = made["_id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("the rule has an id")?;
        for cleared in [json!(null), json!("  ")] {
            let refused = svc
                .update_one_by_id(
                    rule_table,
                    id,
                    Map::from_iter([("outputMetricName".to_string(), cleared)]),
                    None,
                    &props,
                )
                .await;
            assert!(
                matches!(&refused, Err(DbError::BadData(message)) if message.contains("needs an output metric name")),
                "{table}: {refused:?}"
            );
        }
    }

    let service_table = find_table("Service").ok_or("Service table")?;
    let bad_retention = svc
        .create(
            service_table,
            json!({
                "projectId": project_id.to_string(),
                "name": "Bad Retention Service",
                "retainTelemetryDataForDays": -1,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &props,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(bad_retention, Err(DbError::BadData(_))),
        "fewer than no days are refused, got {bad_retention:?}"
    );
    Ok(())
}

/// #17337: the security pipelines look at a project once something arrived for it. The server
/// that stores it notes that in Valkey, by itself.
#[tokio::test]
async fn the_server_notes_for_which_projects_it_stored_security_data() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let env = services.env(&[]);
    let mut datastores = Datastores::connect(&env, LIMIT).await?;
    datastores.clickhouse = clickhouse.clone();
    let _database = AppDatabase::new(&env, &datastores)?;
    let valkey = datastores
        .cache
        .clone()
        .ok_or("the environment names a Valkey")?;

    let key = "security-data-arrivals:LogItemV3";
    let kept = Duration::from_secs(600);
    let [stored, other] = [(); 2].map(|()| Uuid::new_v4().to_string());
    let began = chrono::Utc::now().timestamp_millis();
    valkey
        .note_latest(key, std::slice::from_ref(&other), began - 3_600_000, kept)
        .await?;
    let row = json!({ "projectId": stored, "body": "Accepted publickey for root" });
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", row.to_string().as_bytes())
        .await?;
    let projects = [stored, other];
    let noted = tokio::time::timeout(LIMIT, async {
        loop {
            let latest = valkey.latest_of(key, &projects, began, kept).await?;
            if latest.first().is_some_and(|at| *at >= began) {
                return Ok::<_, ou_cache::CacheError>(latest);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(noted.get(1), Some(&(began - 3_600_000)));
    Ok(())
}

/// Issue #21671: turning monitoring off while a monitor is down with an open auto-resolvable
/// incident records the actor-attributed "turned off monitoring" status event BEFORE resolving
/// the incident flips the monitor back to Operational.
#[tokio::test]
async fn turning_monitoring_off_records_the_switch_before_auto_resolving_incidents() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let pool = &datastores.postgres;
    let svc = database.service();
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let op_status = Uuid::new_v4();
    let off_status = Uuid::new_v4();
    let open_state = Uuid::new_v4();
    let resolved_state = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let tpl_id = Uuid::new_v4().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'SwitchTrace', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("switch-trace-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Alice Operator', $3, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.test", user_id.simple()))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'Operational', $4, '#2ab57d', 1, TRUE, FALSE, NOW(), NOW()),
                  ($2, 1, $3, 'Offline', $5, '#e53e3e', 2, FALSE, TRUE, NOW(), NOW())"#,
    )
    .bind(op_status)
    .bind(off_status)
    .bind(project_id)
    .bind(format!("op-{}", op_status.simple()))
    .bind(format!("off-{}", off_status.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'Investigating', $4, '#e53e3e', 1, TRUE, FALSE, NOW(), NOW()),
                  ($2, 1, $3, 'Resolved', $5, '#2ab57d', 2, FALSE, TRUE, NOW(), NOW())"#,
    )
    .bind(open_state)
    .bind(resolved_state)
    .bind(project_id)
    .bind(format!("inv-{}", open_state.simple()))
    .bind(format!("res-{}", resolved_state.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', $3, '#e53e3e', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("crit-{}", severity_id.simple()))
    .execute(pool)
    .await?;

    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": op_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": { "_type": "URL", "value": "https://example.test" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-down",
                                    "name": "Down",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "createIncidents": true,
                                    "monitorStatusId": off_status.to_string(),
                                    "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                    "incidents": [{
                                        "id": tpl_id,
                                        "title": "Site down",
                                        "autoResolveIncident": true
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout', $3, 'Website', $4, $5, FALSE, NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("checkout-{}", monitor_id.simple()))
    .bind(off_status)
    .bind(&steps)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "isMonitoringOff", "isOwnerNotified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW() - INTERVAL '5 minutes', FALSE, TRUE, NOW() - INTERVAL '5 minutes', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(off_status)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "changeMonitorStatusToId", "createdCriteriaId", "createdIncidentTemplateId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Site down', $3, $4, $5, $6, 'crit-down', $7, NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("site-down-{}", incident_id.simple()))
    .bind(open_state)
    .bind(severity_id)
    .bind(off_status)
    .bind(&tpl_id)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(monitor_id)
        .execute(pool)
        .await?;

    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;
    let mut actor = InteractionProps::root();
    actor.tenant_id = Some(project_id.to_string());
    actor.user_id = Some(user_id.to_string());
    svc.update_one_by_id(
        monitor_table,
        monitor_id,
        json!({ "disableActiveMonitoring": true })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        None,
        &actor,
    )
    .await?;

    type TimelineEventRow = (Uuid, Option<bool>, Option<Uuid>, Option<String>);
    let events: Vec<TimelineEventRow> = sqlx::query_as(
        r#"SELECT "monitorStatusId", "isMonitoringOff", "createdByUserId", "rootCause"
           FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC, "createdAt" ASC"#,
    )
    .bind(monitor_id)
    .fetch_all(pool)
    .await?;

    assert_eq!(
        events.len(),
        3,
        "expected Offline, Offline(monitoring off by Alice), Operational(monitoring off); got: {events:?}"
    );
    assert_eq!(events[0].0, off_status);
    assert_eq!(events[0].1, Some(false));

    assert_eq!(events[1].0, off_status);
    assert_eq!(events[1].1, Some(true));
    assert_eq!(events[1].2, Some(user_id));
    let switch_cause = events[1].3.as_deref().unwrap_or_default();
    assert!(
        switch_cause.contains("turned off monitoring."),
        "missing switch reason: {switch_cause}"
    );
    assert!(
        switch_cause.contains("Alice Operator"),
        "missing actor name in switch reason: {switch_cause}"
    );

    assert_eq!(events[2].0, op_status);
    assert_eq!(events[2].1, Some(true));

    let inc_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(inc_state, resolved_state);
    Ok(())
}
