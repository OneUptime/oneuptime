//! Live PostgreSQL + Cache regression tests for Audit Round 3 Track 2 Wave 1D:
//! - `#16550` (`R3-T2-08`): `ProjectHooks` + `IncomingRequestSecretGuardHooks` policy cache
//!   eviction and `"Specific Monitors"` / `"Monitors With Labels"` last-secret coverage guard.
//! - `#16558` (`R3-T2-16`): lifecycle hooks for `MonitorTemplate`,
//!   `NetworkDeviceDiscoveryScan`, `NetworkSnmpCredentialProfile`,
//!   `NetworkDeviceOidTemplate`, and `NetworkSiteType`.

use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, DbError, DeleteBy, InteractionProps, ListChange, ListChanges,
    PermissionRefreshRelay, PgHookRegistry, PgService, PgServiceConfig, PlanType, RbacEngine,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_billing_and_limits, ProjectBillingConfig,
    LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE, LAST_INCOMING_REQUEST_SECRET_MESSAGE,
};
use ou_domain_core::network_rules::register_network_rule_hooks;
use ou_domain_core::network_sites::register_network_hooks;
use ou_domain_core::probe_pending_work::{self, ProbePendingWork};
use ou_model_hooks::defaults::incoming_request_secret_policy_cache_key;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SNMP_TRAP_EVERY_PROBE_CACHE_KEY: &str = "snmp-trap-receiver-users-generation-every-probe";

fn obj(value: Value) -> TestResult<Map<String, Value>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

fn id_of(record: &Map<String, Value>) -> TestResult<String> {
    Ok(record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string())
}

/// Builds a `PgService` matching production `ou-app/src/database/mod.rs` registration order:
/// `ou_model_hooks` -> `ou_domain_core::hooks` (with shared cache) -> `network_parity` and
/// `network_rules`.
fn production_composed_service(
    pool: &PgPool,
    cache: Arc<LocalCacheBackend>,
) -> TestResult<PgService> {
    composed_service(pool, cache, false)
}

/// [`production_composed_service`], of a server that bills its projects or of one that does not.
fn composed_service(
    pool: &PgPool,
    cache: Arc<LocalCacheBackend>,
    is_billing_enabled: bool,
) -> TestResult<PgService> {
    let mut registry = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    register_model_hooks(&mut registry, &deps)?;

    let billing = ProjectBillingConfig {
        cache: Some(cache),
        pool: Some(pool.clone()),
        ..Default::default()
    };
    register_model_hooks_with_billing_and_limits(
        &mut registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing,
        None,
    )?;
    register_network_hooks(&mut registry)?;
    register_network_rule_hooks(&mut registry)?;

    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            rbac: RbacEngine::new().with_billing_enabled(is_billing_enabled),
            ..Default::default()
        },
    ))
}

fn project_owner(user_id: &str, project_id: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn create_row(
    svc: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Map<String, Value>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("missing table {table_name}")))?;
    let map = data.as_object().cloned().unwrap_or_default();
    svc.create(table, map, props, Vec::new())
        .await
        .map(|res| res.record)
}

async fn seed_project_and_owner(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireIncomingRequestSecret")
           VALUES ($1, 1, $2, $3, false)"#,
    )
    .bind(project_id)
    .bind(format!("R3 T2 Proj {}", project_id.simple()))
    .bind(format!("r3-t2-{}", project_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Owner', $2, $3, false, false)"#,
    )
    .bind(user_id)
    .bind(format!("r3t2-{}@example.com", user_id.simple()))
    .bind(format!("r3t2-{}", user_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, user_id))
}

#[tokio::test]
async fn project_and_incoming_secret_guard_evict_policy_cache_and_enforce_spaced_access(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, Arc::clone(&cache))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let project_table = find_table("Project").ok_or("missing Project")?;
    let secret_table =
        find_table("IncomingRequestSecret").ok_or("missing IncomingRequestSecret")?;
    let policy_key = incoming_request_secret_policy_cache_key(&project_id.to_string());

    let secret = create_row(
        &svc,
        "IncomingRequestSecret",
        json!({
            "projectId": project_id.to_string(),
            "name": "All Monitors Key",
            "secretValue": "strong-secret-value-for-guard-test-1",
            "monitorAccess": "All Monitors",
        }),
        &owner,
    )
    .await?;
    let secret_id = Uuid::parse_str(&id_of(&secret)?)?;

    // Prime policy cache -> enabling Project.requireIncomingRequestSecret evicts it immediately.
    cache
        .set(
            &policy_key,
            "cached-policy-before-enable".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    svc.update_by(
        project_table,
        UpdateBy::by_id(
            project_id,
            obj(json!({ "requireIncomingRequestSecret": true }))?,
            InteractionProps::root(),
        ),
    )
    .await?;
    assert!(
        cache.get(&policy_key).await?.is_none(),
        "enabling Project.requireIncomingRequestSecret must evict incoming-request-secret-policy-v3"
    );

    // Narrowing the only secret to "Specific Monitors" with 0 monitors must be refused!
    let narrow_err = svc
        .update_by(
            secret_table,
            UpdateBy::by_id(
                secret_id,
                obj(json!({ "monitorAccess": "Specific Monitors" }))?,
                owner.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected narrowing last covering secret to Specific Monitors to fail")?;
    match narrow_err {
        DbError::BadData(msg) => assert_eq!(msg, LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE),
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // Deleting the last covering secret must also be refused.
    let del_err = svc
        .delete_by(secret_table, DeleteBy::by_id(secret_id, owner.clone()))
        .await
        .err()
        .ok_or("expected deleting last covering secret to fail")?;
    match del_err {
        DbError::BadData(msg) => assert_eq!(msg, LAST_INCOMING_REQUEST_SECRET_MESSAGE),
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // Prime policy cache -> disabling Project.requireIncomingRequestSecret evicts it immediately.
    cache
        .set(
            &policy_key,
            "cached-policy-before-disable".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    svc.update_by(
        project_table,
        UpdateBy::by_id(
            project_id,
            obj(json!({ "requireIncomingRequestSecret": false }))?,
            InteractionProps::root(),
        ),
    )
    .await?;
    assert!(
        cache.get(&policy_key).await?.is_none(),
        "disabling Project.requireIncomingRequestSecret must evict incoming-request-secret-policy-v3"
    );

    Ok(())
}

/// The only secret of a project that asks one of every incoming request keeps a monitor, however
/// its monitors are taken off: by a whole list, or by their entries (`removeFromList`, #17647).
#[tokio::test]
async fn the_only_incoming_request_secret_keeps_its_last_monitor() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let svc = production_composed_service(&pool, Arc::new(LocalCacheBackend::new(1_000)))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let secrets = find_table("IncomingRequestSecret").ok_or("missing IncomingRequestSecret")?;
    let (status, first, second) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"##,
    )
    .bind(status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for monitor in [first, second] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $1::text, $1::text, 'IncomingRequest', $3)"#,
        )
        .bind(monitor)
        .bind(project_id)
        .bind(status)
        .execute(&pool)
        .await?;
    }
    let secret = create_row(
        &svc,
        "IncomingRequestSecret",
        json!({
            "projectId": project_id.to_string(),
            "name": "Two monitors",
            "secretValue": "strong-secret-value-for-guard-test-2",
            "monitorAccess": "Specific Monitors",
            "monitors": [first, second],
        }),
        &owner,
    )
    .await?;
    let secret_id = Uuid::parse_str(&id_of(&secret)?)?;
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    let take_off = |remove: Vec<Uuid>| {
        let change = ListChange {
            add: Vec::new(),
            remove,
        };
        let changes = ListChanges::from([("monitors".to_string(), change)]);
        svc.update_one_by_id(secrets, secret_id, Map::new(), Some(changes), &owner)
    };
    let refused = Err(DbError::BadData(
        LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
    ));
    assert_eq!(take_off(vec![first, second]).await, refused);
    assert_eq!(take_off(vec![first]).await, Ok(1));
    assert_eq!(take_off(vec![second]).await, refused);
    let none = obj(json!({ "monitors": [] }))?;
    let whole = svc.update_one_by_id(secrets, secret_id, none, None, &owner);
    assert_eq!(whole.await, refused);
    let left: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "IncomingRequestSecretMonitor" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(secret_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(left, [second]);
    Ok(())
}

#[tokio::test]
async fn monitor_template_delete_refused_while_referenced_by_policy_or_auto_import_rule(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, _owner_id) = seed_project_and_owner(&pool).await?;
    let template_table = find_table("MonitorTemplate").ok_or("missing MonitorTemplate")?;
    let root = InteractionProps::root();

    let template = create_row(
        &svc,
        "MonitorTemplate",
        json!({
            "projectId": project_id.to_string(),
            "templateName": "Core Switch Ping",
            "monitorType": "Ping",
            "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } },
        }),
        &root,
    )
    .await?;
    let template_id = Uuid::parse_str(&id_of(&template)?)?;

    // 1. Reference via NetworkAlertPolicy -> delete refused naming the policy.
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "monitorTemplateId", "isEnabled")
           VALUES ($1, 1, $2, 'Warehouse Switches', $3, true)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(template_id)
    .execute(&pool)
    .await?;

    let policy_err = svc
        .delete_by(template_table, DeleteBy::by_id(template_id, root.clone()))
        .await
        .err()
        .ok_or("expected MonitorTemplate delete to fail while referenced by NetworkAlertPolicy")?;
    match policy_err {
        DbError::BadData(msg) => {
            assert!(msg.contains("Core Switch Ping"), "msg={msg}");
            assert!(msg.contains("1 network alert policy"), "msg={msg}");
            assert!(msg.contains("Warehouse Switches"), "msg={msg}");
        }
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    sqlx::query(r#"DELETE FROM "NetworkAlertPolicy" WHERE "_id" = $1"#)
        .bind(policy_id)
        .execute(&pool)
        .await?;

    // 2. Reference via NetworkDeviceAutoImportRule -> delete refused naming the rule.
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name", "monitorTemplateId", "isEnabled")
           VALUES ($1, 1, $2, 'Campus Routers Rule', $3, true)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(template_id)
    .execute(&pool)
    .await?;

    let rule_err = svc
        .delete_by(template_table, DeleteBy::by_id(template_id, root.clone()))
        .await
        .err()
        .ok_or("expected MonitorTemplate delete to fail while referenced by auto-import rule")?;
    match rule_err {
        DbError::BadData(msg) => {
            assert!(msg.contains("Core Switch Ping"), "msg={msg}");
            assert!(
                msg.contains("1 network device auto-import rule"),
                "msg={msg}"
            );
            assert!(msg.contains("Campus Routers Rule"), "msg={msg}");
        }
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // 3. Detaching the rule allows deletion to succeed.
    sqlx::query(
        r#"UPDATE "NetworkDeviceAutoImportRule" SET "monitorTemplateId" = NULL WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .execute(&pool)
    .await?;

    svc.delete_by(template_table, DeleteBy::by_id(template_id, root))
        .await?;

    Ok(())
}

/// A rule that is switched on makes the monitors of its template, so that takes the right to make
/// monitors, as picking the template does (#17002).
#[tokio::test]
async fn an_import_rule_is_switched_on_by_somebody_who_may_make_its_monitors() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let svc = production_composed_service(&pool, Arc::new(LocalCacheBackend::new(1_000)))?;
    let (project, user) = seed_project_and_owner(&pool).await?;
    let (project, user) = (project.to_string(), user.to_string());
    let stored = InteractionProps::root_no_hooks();
    let template = json!({
        "projectId": project,
        "templateName": "The switch answers",
        "monitorType": "Ping",
        "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{}] } },
    });
    let template = create_row(&svc, "MonitorTemplate", template, &stored).await?;
    let rule = json!({
        "projectId": project,
        "name": "Switches",
        "isEnabled": false,
        "ipMatchTarget": "10.0.0.0/8",
        "monitorTemplateId": id_of(&template)?,
    });
    let rule = create_row(&svc, "NetworkDeviceAutoImportRule", rule, &stored).await?;
    let rule = Uuid::parse_str(&id_of(&rule)?)?;

    let owner = project_owner(&user, &project);
    let mut editor = owner.clone();
    if let Some(access) = editor.user_tenant_access_permission.get_mut(&project) {
        access.permissions = vec![
            UserPermission::allow("ReadNetworkDeviceAutoImportRule"),
            UserPermission::allow("EditNetworkDeviceAutoImportRule"),
        ];
    }
    let table = find_table("NetworkDeviceAutoImportRule").ok_or("no import rules")?;
    let write = |written: Value, who: &InteractionProps| {
        let written = written.as_object().cloned().unwrap_or_default();
        svc.update_by(table, UpdateBy::by_id(rule, written, who.clone()))
    };
    let renamed = write(json!({ "name": "Core switches" }), &editor).await?;
    assert_eq!(renamed, 1);
    let refused = write(json!({ "isEnabled": true }), &editor).await;
    let Err(DbError::NotAuthorized(refusal)) = refused else {
        return Err(format!("not refused: {refused:?}").into());
    };
    assert!(
        refusal.starts_with("You do not have permission to create monitors."),
        "{refusal}"
    );
    assert_eq!(write(json!({ "isEnabled": true }), &owner).await?, 1);
    // Switching it off makes nothing.
    assert_eq!(write(json!({ "isEnabled": false }), &editor).await?, 1);
    Ok(())
}

/// On a server that bills its projects, a scan is made on, and moved to, the project's own probes
/// only: the global ones are OneUptime's, and run none. A self-hosted server's global probes are
/// its owner's, and run scans as ever.
#[tokio::test]
async fn a_scan_is_refused_on_a_probe_that_oneuptime_hosts() -> TestResult {
    const REFUSAL: &str = "OneUptime's probes on the internet do not run discovery scans. Pick one of your own probes, on the network you want to scan.";
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (project, owner) = seed_project_and_owner(&pool).await?;
    let (other_project, _) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner.to_string(), &project.to_string());
    let scans = find_table("NetworkDeviceDiscoveryScan").ok_or("the scans' table")?;
    let mut probes = Vec::new();
    for (of, is_global) in [
        (Some(project), false),
        (None, true),
        (Some(other_project), false),
    ] {
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "isGlobalProbe", "name", "slug", "key", "probeVersion")
               VALUES ($1, 1, $2, $3, 'Probe', $1::text, $1::text, '1.0.0')"#,
        )
        .bind(probe)
        .bind(of)
        .bind(is_global)
        .execute(&pool)
        .await?;
        probes.push(probe);
    }
    let [own, global, theirs] = probes[..] else {
        return Err("three probes".into());
    };

    // What every record that a project's records name is held to.
    let not_the_projects =
        format!("records that are not in this project: Scanning Probe \"{theirs}\".");
    for (is_billing_enabled, on_global) in [(false, None), (true, Some(REFUSAL))] {
        let cache = Arc::new(LocalCacheBackend::new(64));
        let service = composed_service(&pool, cache, is_billing_enabled)?;
        let scan = |probe: Uuid| json!({ "projectId": project, "probeId": probe, "cidr": "192.168.1.0/24" });
        let on_own = create_row(&service, scans.table_name, scan(own), &owner).await?;
        let on_own = Uuid::parse_str(&id_of(&on_own)?)?;
        for (probe, refusal) in [
            (global, on_global),
            (theirs, Some(not_the_projects.as_str())),
        ] {
            let said = |tried: Option<DbError>| tried.map(|refused| refused.to_string());
            let made = create_row(&service, scans.table_name, scan(probe), &owner).await;
            let move_to_it = obj(json!({ "probeId": probe }))?;
            let moved = service
                .update_by(scans, UpdateBy::by_id(on_own, move_to_it, owner.clone()))
                .await;
            for tried in [said(made.err()), said(moved.err())] {
                match (tried, refusal) {
                    (None, None) => {}
                    (Some(said), Some(refusal)) => assert!(said.contains(refusal), "{said}"),
                    (tried, _) => {
                        return Err(
                            format!("billing {is_billing_enabled}, {probe}: {tried:?}").into()
                        )
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn network_discovery_scan_hooks_validate_wake_retire_and_refresh_live_registration(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, Arc::clone(&cache))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let (other_project_id, _) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let scan_table =
        find_table("NetworkDeviceDiscoveryScan").ok_or("missing NetworkDeviceDiscoveryScan")?;

    let probe_id = Uuid::new_v4();
    let other_probe_id = Uuid::new_v4();
    for (pid, proj) in [(probe_id, project_id), (other_probe_id, other_project_id)] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus")
               VALUES ($1, 1, $2, $3, $4, $5, '1.0.0', 'Connected')"#,
        )
        .bind(pid)
        .bind(proj)
        .bind(format!("Probe {}", pid.simple()))
        .bind(format!("probe-{}", pid.simple()))
        .bind(Uuid::new_v4().to_string())
        .execute(&pool)
        .await?;
    }

    // 1. Reject invalid CIDR, reversed octet range, oversized /16 (>32,768 hosts), overlong name, and cross-project probe.
    for bad_cidr in ["10.0.0.0/99", "10.22-16.0.1", "10.0.0.0/16", "not-a-cidr"] {
        let err = create_row(
            &svc,
            "NetworkDeviceDiscoveryScan",
            json!({
                "projectId": project_id.to_string(),
                "probeId": probe_id.to_string(),
                "cidr": bad_cidr,
            }),
            &owner,
        )
        .await
        .err()
        .ok_or_else(|| format!("expected CIDR {bad_cidr} to be rejected"))?;
        assert!(matches!(err, DbError::BadData(_)), "got {err:?}");
    }

    let long_name_err = create_row(
        &svc,
        "NetworkDeviceDiscoveryScan",
        json!({
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "cidr": "192.168.1.0/24",
            "name": "x".repeat(101),
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected >100-char scan name to be rejected")?;
    assert!(matches!(long_name_err, DbError::BadData(_)));

    let cross_probe_err = create_row(
        &svc,
        "NetworkDeviceDiscoveryScan",
        json!({
            "projectId": project_id.to_string(),
            "probeId": other_probe_id.to_string(),
            "cidr": "192.168.1.0/24",
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected cross-project probe to be rejected")?;
    assert!(matches!(cross_probe_err, DbError::BadData(_)));

    // 2. Valid create normalizes whitespace/newlines in name AND wakes the probe.
    let pending_key = probe_pending_work::key_for(&probe_id.to_string());
    assert!(cache.get(&pending_key).await?.is_none());

    let created = create_row(
        &svc,
        "NetworkDeviceDiscoveryScan",
        json!({
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "cidr": "192.168.1.0/24",
            "name": "  Office\n\tSwitches  ",
        }),
        &owner,
    )
    .await?;
    let scan_id = Uuid::parse_str(&id_of(&created)?)?;
    assert_eq!(
        created.get("name").and_then(Value::as_str),
        Some("Office Switches")
    );

    let pending_raw = cache
        .get(&pending_key)
        .await?
        .ok_or("expected ProbePendingWork hint after scan create")?;
    let pending_state =
        ProbePendingWork::from_json_str(&pending_raw).ok_or("invalid ProbePendingWork JSON")?;
    assert_eq!(
        pending_state
            .flags
            .get(probe_pending_work::feature::DISCOVERY_SCANS),
        Some(&true),
        "creating a discovery scan must mark discoveryScans pending on its probe"
    );

    // 3. on_find_success live registration refresh: device exists -> true + registeredDeviceId; deleted -> false!
    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId")
           VALUES ($1, 1, $2, 'Core-1', $3, '192.168.1.10', $4)"#,
    )
    .bind(device_id)
    .bind(project_id)
    .bind(format!("core-1-{}", device_id.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "status" = 'Completed',
               "discoveredDevices" = $2::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(scan_id)
    .bind(json!([
        { "ipAddress": "192.168.1.10", "isAlreadyRegistered": false },
        { "ipAddress": "192.168.1.20", "isAlreadyRegistered": true, "registeredDeviceId": Uuid::new_v4().to_string() }
    ]))
    .execute(&pool)
    .await?;

    let mut find_q = Map::new();
    find_q.insert("_id".to_string(), json!(scan_id.to_string()));
    let find_sel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("discoveredDevices".to_string(), Value::Bool(true)),
    ]);
    let found = svc
        .find_by(
            scan_table,
            find_q.clone(),
            Some(&find_sel),
            None,
            0,
            1,
            &owner,
            false,
        )
        .await?;
    let hosts = found.rows[0]
        .get("discoveredDevices")
        .and_then(Value::as_array)
        .ok_or("missing discoveredDevices")?;
    assert_eq!(hosts[0].get("isAlreadyRegistered"), Some(&json!(true)));
    assert_eq!(
        hosts[0].get("registeredDeviceId"),
        Some(&json!(device_id.to_string()))
    );
    assert_eq!(hosts[1].get("isAlreadyRegistered"), Some(&json!(false)));
    assert!(hosts[1].get("registeredDeviceId").is_none());

    // Soft-delete the NetworkDevice -> find_by flips isAlreadyRegistered back to false!
    sqlx::query(r#"UPDATE "NetworkDevice" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(device_id)
        .execute(&pool)
        .await?;
    let found_after_del = svc
        .find_by(
            scan_table,
            find_q,
            Some(&find_sel),
            None,
            0,
            1,
            &owner,
            false,
        )
        .await?;
    let hosts_after = found_after_del.rows[0]
        .get("discoveredDevices")
        .and_then(Value::as_array)
        .ok_or("missing discoveredDevices")?;
    assert_eq!(
        hosts_after[0].get("isAlreadyRegistered"),
        Some(&json!(false))
    );
    assert!(hosts_after[0].get("registeredDeviceId").is_none());

    // 4. No-op CIDR save preserves Completed status and discoveredDevices.
    cache.delete(&pending_key).await?;
    svc.update_by(
        scan_table,
        UpdateBy::by_id(
            scan_id,
            obj(json!({ "cidr": "192.168.1.0/24" }))?,
            owner.clone(),
        ),
    )
    .await?;
    let status_after_noop: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#)
            .bind(scan_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_after_noop, "Completed");
    assert!(
        cache.get(&pending_key).await?.is_none(),
        "no-op sweep save must not wake probe"
    );

    // 5. Non-root ProjectOwner CIDR change succeeds past update:[] status ACLs, retires run to Pending, clears hosts, and wakes probe!
    svc.update_by(
        scan_table,
        UpdateBy::by_id(scan_id, obj(json!({ "cidr": "192.168.2.0/24" }))?, owner),
    )
    .await?;
    let (status_after_change, hosts_is_null): (String, bool) = sqlx::query_as(
        r#"SELECT "status", ("discoveredDevices" IS NULL) FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(scan_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_after_change, "Pending");
    assert!(
        hosts_is_null,
        "sweep change must clear stale discoveredDevices"
    );
    let woken_raw = cache
        .get(&pending_key)
        .await?
        .ok_or("expected probe wake hint after sweep change")?;
    let woken = ProbePendingWork::from_json_str(&woken_raw).ok_or("invalid ProbePendingWork")?;
    assert_eq!(
        woken
            .flags
            .get(probe_pending_work::feature::DISCOVERY_SCANS),
        Some(&true)
    );

    Ok(())
}

/// A scan's list of credentials is rebuilt from the credential that somebody writes, one that
/// looks encrypted too: they read back what they wrote, and not what it is the ciphertext of.
#[tokio::test]
async fn a_scans_credentials_read_back_as_they_were_written() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let svc = production_composed_service(&pool, Arc::new(LocalCacheBackend::new(1_000)))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
           VALUES ($1, 1, $2, 'Berlin', $1::text, $1::text, '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let scan = create_row(
        &svc,
        "NetworkDeviceDiscoveryScan",
        json!({
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "cidr": "192.168.1.0/24",
            "isSnmpEnabled": true,
            "snmpVersion": "V2c",
            "snmpCommunityString": "public",
        }),
        &owner,
    )
    .await?;
    let scan_id = Uuid::parse_str(&id_of(&scan)?)?;
    let seen = ou_crypto::encrypt("the password of another", svc.encryption_secret());
    let table = find_table("NetworkDeviceDiscoveryScan").ok_or("no such table")?;
    for written in ["private", seen.as_str()] {
        let credential = obj(json!({ "snmpCommunityString": written }))?;
        svc.update_one_by_id(table, scan_id, credential, None, &owner)
            .await?;
        let configs = Map::from_iter([("snmpConfigs".to_string(), Value::Bool(true))]);
        let scan = svc
            .find_one_by_id(table, scan_id, Some(&configs), &owner)
            .await?
            .ok_or("no scan")?;
        let kept = &scan["snmpConfigs"][0]["snmpCommunityString"];
        assert_eq!(kept, written, "{scan:?}");
    }
    Ok(())
}

#[tokio::test]
async fn network_snmp_credential_profile_hooks_trim_name_and_bump_trap_generation() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, Arc::clone(&cache))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let table =
        find_table("NetworkSnmpCredentialProfile").ok_or("missing NetworkSnmpCredentialProfile")?;

    // Blank name rejected on create.
    let blank_err = create_row(
        &svc,
        "NetworkSnmpCredentialProfile",
        json!({
            "projectId": project_id.to_string(),
            "name": "   ",
            "snmpVersion": "V2c",
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected blank profile name to be rejected")?;
    assert!(matches!(blank_err, DbError::BadData(_)));

    // Valid create trims surrounding whitespace.
    let profile = create_row(
        &svc,
        "NetworkSnmpCredentialProfile",
        json!({
            "projectId": project_id.to_string(),
            "name": "  Branch Switches v2c  ",
            "snmpVersion": "V2c",
            "snmpCommunityString": "initial-comm",
        }),
        &owner,
    )
    .await?;
    let profile_id = Uuid::parse_str(&id_of(&profile)?)?;
    assert_eq!(
        profile.get("name").and_then(Value::as_str),
        Some("Branch Switches v2c")
    );

    // Blank name rejected on update.
    let blank_upd = svc
        .update_by(
            table,
            UpdateBy::by_id(profile_id, obj(json!({ "name": "   " }))?, owner.clone()),
        )
        .await
        .err()
        .ok_or("expected blank profile name on update to be rejected")?;
    assert!(matches!(blank_upd, DbError::BadData(_)));

    // Label-only update (name/description) does NOT bump snmp-trap-receiver-users-generation-every-probe.
    assert!(cache.get(SNMP_TRAP_EVERY_PROBE_CACHE_KEY).await?.is_none());
    svc.update_by(
        table,
        UpdateBy::by_id(
            profile_id,
            obj(json!({ "name": "  Renamed Switches  ", "description": "updated desc" }))?,
            owner.clone(),
        ),
    )
    .await?;
    assert!(
        cache.get(SNMP_TRAP_EVERY_PROBE_CACHE_KEY).await?.is_none(),
        "label-only SNMP profile update must not bump snmp-trap-receiver-users-generation"
    );

    // Credential update bumps snmp-trap-receiver-users-generation-every-probe!
    svc.update_by(
        table,
        UpdateBy::by_id(
            profile_id,
            obj(json!({ "snmpCommunityString": "rotated-comm" }))?,
            owner,
        ),
    )
    .await?;
    assert!(
        cache.get(SNMP_TRAP_EVERY_PROBE_CACHE_KEY).await?.is_some(),
        "credential update on SNMP profile must bump snmp-trap-receiver-users-generation-every-probe"
    );

    Ok(())
}

#[tokio::test]
async fn network_device_oid_template_hooks_validate_and_normalize_oids_and_tables() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let table = find_table("NetworkDeviceOidTemplate").ok_or("missing NetworkDeviceOidTemplate")?;

    // Reject non-numeric OID on create.
    let bad_oid_err = create_row(
        &svc,
        "NetworkDeviceOidTemplate",
        json!({
            "projectId": project_id.to_string(),
            "name": "Bad OID Template",
            "oids": [{ "oid": "sysUpTime.0", "name": "Uptime" }],
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected non-numeric OID rejection")?;
    assert!(matches!(bad_oid_err, DbError::BadData(_)));

    // Reject invalid table column OID and out-of-range maxRows on create.
    let bad_table_err = create_row(
        &svc,
        "NetworkDeviceOidTemplate",
        json!({
            "projectId": project_id.to_string(),
            "name": "Bad Table Template",
            "tables": [{
                "name": "VPN Tunnels",
                "key": "vpn_tunnels",
                "maxRows": 999,
                "columns": [{ "oid": "1.3.6.1.4.1.1", "name": "Peer" }]
            }],
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected out-of-range maxRows rejection")?;
    assert!(matches!(bad_table_err, DbError::BadData(_)));

    // Valid create strips leading `.`, drops blank editor rows, and deduplicates OIDs.
    let created = create_row(
        &svc,
        "NetworkDeviceOidTemplate",
        json!({
            "projectId": project_id.to_string(),
            "name": "Clean Template",
            "oids": [
                { "oid": " .1.3.6.1.2.1.1.3.0 ", "name": " Uptime " },
                { "oid": "1.3.6.1.2.1.1.3.0", "name": "Duplicate" },
                { "oid": "   ", "name": "Blank row" }
            ],
            "tables": [{
                "name": "Radios",
                "key": "WiFi Radios!",
                "kind": "WifiRadio",
                "columns": [{ "oid": ".1.3.6.1.4.1.9.1", "name": "Channel", "role": "Channel" }]
            }],
        }),
        &owner,
    )
    .await?;
    let template_id = Uuid::parse_str(&id_of(&created)?)?;
    let oids = created
        .get("oids")
        .and_then(Value::as_array)
        .ok_or("missing oids")?;
    assert_eq!(oids.len(), 1);
    assert_eq!(oids[0].get("oid"), Some(&json!("1.3.6.1.2.1.1.3.0")));
    assert_eq!(oids[0].get("name"), Some(&json!("Uptime")));

    let tables = created
        .get("tables")
        .and_then(Value::as_array)
        .ok_or("missing tables")?;
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].get("key"), Some(&json!("wifi_radios")));

    // Reject duplicate table keys on update.
    let dup_tbl_err = svc
        .update_by(
            table,
            UpdateBy::by_id(
                template_id,
                obj(json!({
                    "tables": [
                        { "name": "A", "key": "dup_key", "columns": [{ "oid": "1.3.6.1.4.1.1" }] },
                        { "name": "B", "key": "dup_key", "columns": [{ "oid": "1.3.6.1.4.1.2" }] }
                    ]
                }))?,
                owner,
            ),
        )
        .await
        .err()
        .ok_or("expected duplicate table key rejection on update")?;
    assert!(matches!(dup_tbl_err, DbError::BadData(_)));

    Ok(())
}

#[tokio::test]
async fn network_site_type_hooks_enforce_hierarchy_cycles_inversion_unit_level_and_order(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, owner_id) = seed_project_and_owner(&pool).await?;
    let (other_project_id, _) = seed_project_and_owner(&pool).await?;
    let owner = project_owner(&owner_id.to_string(), &project_id.to_string());
    let type_table = find_table("NetworkSiteType").ok_or("missing NetworkSiteType")?;

    // 1. Sibling order auto-increments (1, 2) when omitted.
    let region = create_row(
        &svc,
        "NetworkSiteType",
        json!({
            "projectId": project_id.to_string(),
            "name": "Region",
            "isUnitLevel": false,
        }),
        &owner,
    )
    .await?;
    let region_id = Uuid::parse_str(&id_of(&region)?)?;
    assert_eq!(region.get("order"), Some(&json!(1)));

    let campus = create_row(
        &svc,
        "NetworkSiteType",
        json!({
            "projectId": project_id.to_string(),
            "name": "Campus",
            "isUnitLevel": false,
        }),
        &owner,
    )
    .await?;
    let campus_id = Uuid::parse_str(&id_of(&campus)?)?;
    assert_eq!(campus.get("order"), Some(&json!(2)));

    // Make Building child of Region, and Rack unit-level child of Building.
    let building = create_row(
        &svc,
        "NetworkSiteType",
        json!({
            "projectId": project_id.to_string(),
            "name": "Building",
            "parentNetworkSiteTypeId": region_id.to_string(),
            "isUnitLevel": false,
        }),
        &owner,
    )
    .await?;
    let building_id = Uuid::parse_str(&id_of(&building)?)?;

    let rack = create_row(
        &svc,
        "NetworkSiteType",
        json!({
            "projectId": project_id.to_string(),
            "name": "Rack",
            "parentNetworkSiteTypeId": building_id.to_string(),
            "isUnitLevel": true,
        }),
        &owner,
    )
    .await?;
    let rack_id = Uuid::parse_str(&id_of(&rack)?)?;

    // 2. Unit-level parent rejected on create.
    let unit_parent_err = create_row(
        &svc,
        "NetworkSiteType",
        json!({
            "projectId": project_id.to_string(),
            "name": "Shelf",
            "parentNetworkSiteTypeId": rack_id.to_string(),
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected unit-level parent rejection")?;
    assert!(matches!(unit_parent_err, DbError::BadData(_)));

    // 3. Self-parent rejected on update.
    let self_err = svc
        .update_by(
            type_table,
            UpdateBy::by_id(
                region_id,
                obj(json!({ "parentNetworkSiteTypeId": region_id.to_string() }))?,
                owner.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected self-parent rejection")?;
    assert!(matches!(self_err, DbError::BadData(_)));

    // 4. Descendant cycle rejected on update (Region -> Building).
    let cycle_err = svc
        .update_by(
            type_table,
            UpdateBy::by_id(
                region_id,
                obj(json!({ "parentNetworkSiteTypeId": building_id.to_string() }))?,
                owner.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected descendant cycle rejection")?;
    match cycle_err {
        DbError::BadData(msg) => assert!(msg.contains("descendants"), "msg={msg}"),
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // 5. Setting isUnitLevel = true on a type with child types rejected.
    let unit_child_err = svc
        .update_by(
            type_table,
            UpdateBy::by_id(
                building_id,
                obj(json!({ "isUnitLevel": true }))?,
                owner.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected isUnitLevel=true rejection while child type exists")?;
    assert!(matches!(unit_child_err, DbError::BadData(_)));

    // 6. Retroactive concrete NetworkSite tree inversion rejected:
    //    Place a Campus site under a Region site, then try moving Region under Campus!
    let site_region = Uuid::new_v4();
    let site_campus = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "networkSiteTypeId", "materializedPath", "depth")
           VALUES ($1, 1, $2, 'US-East', $3, $4, $5, 0)"#,
    )
    .bind(site_region)
    .bind(project_id)
    .bind(format!("us-east-{}", site_region.simple()))
    .bind(region_id)
    .bind(format!("/{site_region}/"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "networkSiteTypeId", "parentSiteId", "materializedPath", "depth")
           VALUES ($1, 1, $2, 'HQ Campus', $3, $4, $5, $6, 1)"#,
    )
    .bind(site_campus)
    .bind(project_id)
    .bind(format!("hq-campus-{}", site_campus.simple()))
    .bind(campus_id)
    .bind(site_region)
    .bind(format!("/{site_region}/{site_campus}/"))
    .execute(&pool)
    .await?;

    let inversion_err = svc
        .update_by(
            type_table,
            UpdateBy::by_id(
                region_id,
                obj(json!({ "parentNetworkSiteTypeId": campus_id.to_string() }))?,
                owner,
            ),
        )
        .await
        .err()
        .ok_or("expected retroactive site tree inversion rejection")?;
    match inversion_err {
        DbError::BadData(msg) => assert!(msg.contains("existing site"), "msg={msg}"),
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // 7. Moving a NetworkSiteType to another project is rejected even for root.
    let cross_proj_err = svc
        .update_by(
            type_table,
            UpdateBy::by_id(
                campus_id,
                obj(json!({ "projectId": other_project_id.to_string() }))?,
                InteractionProps::root(),
            ),
        )
        .await
        .err()
        .ok_or("expected cross-project move rejection")?;
    assert!(matches!(cross_proj_err, DbError::BadData(_)));

    Ok(())
}
