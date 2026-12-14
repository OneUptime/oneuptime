//! The app's database layer: one `PgServiceConfig` every `PgService` is
//! built from, with every crate's model hooks, and the service the stores
//! share, on the app's own pool.

use ou_app::database::{register_model_hooks, AppDatabase};
use ou_app::datastores::Datastores;
use ou_config::EnvSource;
use ou_db_pg::{find_table, HookRegistryError, InteractionProps, PgHookRegistry};
use serde_json::{json, Map};

use crate::support::{Services, TestResult, LIMIT};

#[test]
fn the_registry_holds_every_crates_hooks_once() -> TestResult {
    let mut app = PgHookRegistry::new();
    register_model_hooks(&mut app, false, None)?;
    let mut each_crates = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(
        &mut each_crates,
        &ou_model_hooks::ModelHookDeps::default(),
    )?;
    ou_domain_incidents::hooks::register_model_hooks(
        &mut each_crates,
        &ou_domain_incidents::hooks::IncidentsHookDeps::new(false),
    )?;
    ou_ai::hooks::register_model_hooks(&mut each_crates)?;
    ou_notifications::model_hooks::register_model_hooks(&mut each_crates)?;
    ou_domain_core::hooks::register_model_hooks(&mut each_crates)?;
    assert_eq!(app.table_names(), each_crates.table_names());
    // The incidents', the on-call policies', the AI models', the chat links'
    // and the files', projects' and saved views' hooks are Node's too: a
    // person's AI conversations and runs' events are theirs, a chat link is
    // read only as signing in wrote it, and a person's saved views are theirs
    // but those shared with the project.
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
        "WorkspaceUserAuthToken",
        "File",
        "Project",
        "TableView",
    ] {
        assert!(tables.contains(&table), "{tables:?}");
    }
    // A model's hooks have one owner: registering a crate's again is refused
    // for every table it hooks.
    let mut again = app.clone();
    match register_model_hooks(&mut again, true, None) {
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
    // Model changes are published on Valkey; the audit log and the workflow
    // triggers wait for their ports.
    assert!(config.realtime_emitter.is_some());
    assert!(config.audit_emitter.is_none());
    assert!(config.workflow_emitter.is_none());
    // An install that does not bill its projects, as BILLING_ENABLED says.
    assert!(!config.rbac.is_billing_enabled);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, false, None)?;
    assert_eq!(config.hooks.table_names(), hooks.table_names());

    // The shared service runs the same hooks, on the app's database.
    let service = database.service();
    assert_eq!(service.hooks().table_names(), hooks.table_names());
    let user = find_table("User").ok_or("the User table")?;
    let users = service
        .count_by(user, Map::new(), None, &InteractionProps::root(), false)
        .await?;
    assert_eq!(users.count, 0);

    // Without Valkey nothing is published, and without ENCRYPTION_SECRET the
    // key is Node's default.
    let without_valkey = EnvSource::from_pairs(
        services
            .pairs
            .iter()
            .filter(|(name, _)| !name.starts_with("VALKEY_"))
            .cloned(),
    );
    let datastores = Datastores::connect(&without_valkey, LIMIT).await?;
    let config = AppDatabase::new(&without_valkey, &datastores)?.config();
    assert!(config.realtime_emitter.is_none());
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
        sqlx::query(&statement)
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
