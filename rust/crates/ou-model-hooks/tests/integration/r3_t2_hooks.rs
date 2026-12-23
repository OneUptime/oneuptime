//! Live PostgreSQL + Cache regression tests for Audit Round 3 Track 2 Wave 1D (`#16550`):
//! - `ProbeHooks`: immediate `probe-auth-key-hash-<id>` `"revoked"` sentinel eviction on key
//!   rotation / scope change / delete, `probe-key-reset-<id>` key-reset SHA-256 recording,
//!   `snmp-trap-receiver-users-generation` bump, and `Monitor.isAllProbesDisconnectedFromThisMonitor`
//!   refresh on `connectionStatus` transitions.
//! - `IncomingRequestSecretHooks`: `secretValue` validation (`IncomingRequestSecretRules`),
//!   `monitorAccess` validation/defaulting, clearing unused `monitors`/`labels` join rows,
//!   and immediate `incoming-request-secret-policy-v3-<projectId>` cache eviction on create,
//!   update, and delete.

use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::resource_defaults::{
    probe_auth_cache_key, probe_key_reset_cache_key, PROBE_AUTH_KEY_REVOKED_SENTINEL,
    SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE,
};
use ou_model_hooks::wave4_defaults_and_checks::incoming_request_secret_policy_cache_key;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

fn service_with_cache(pool: &PgPool, cache: Arc<LocalCacheBackend>) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache);
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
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

async fn seed_project_and_owner(pool: &PgPool, svc: &PgService) -> TestResult<(String, String)> {
    let project = create_row(
        svc,
        "Project",
        json!({ "name": format!("R3 T2 {}", Uuid::new_v4().simple()) }),
        &InteractionProps::root(),
    )
    .await?;
    let project_id = id_of(&project)?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Owner', $2, $3, false, false)"#,
    )
    .bind(user_id)
    .bind(format!("owner-{}@example.com", user_id.simple()))
    .bind(format!("owner-{}", user_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, user_id.to_string()))
}

#[tokio::test]
async fn probe_hooks_key_rotation_delete_trap_gen_and_connection_status_refresh() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, _owner_id) = seed_project_and_owner(&pool, &svc).await?;
    let probe_table = find_table("Probe").ok_or("missing Probe")?;

    let old_key = format!("old-key-{}", Uuid::new_v4());
    let probe = create_row(
        &svc,
        "Probe",
        json!({
            "projectId": project_id,
            "name": "R3 T2 Probe",
            "key": old_key,
            "connectionStatus": "connected",
            "shouldAutoEnableProbeOnNewMonitors": false,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let probe_id = id_of(&probe)?;
    let probe_uuid = Uuid::parse_str(&probe_id)?;
    let auth_key = probe_auth_cache_key(&probe_id);
    let reset_key = probe_key_reset_cache_key(&probe_id);
    let trap_gen_key = format!(
        "{SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE}-probe:{}",
        probe_id.to_ascii_lowercase()
    );

    // 1. Prime cached probe auth key hash (simulating 120s ProbeAuthCache).
    cache
        .set(
            &auth_key,
            "cached-old-key-hash".to_string(),
            Duration::from_secs(120),
        )
        .await?;

    // Rotate Probe.key -> auth cache immediately overwritten with "revoked" sentinel
    // and probe-key-reset-<id> records SHA-256 of old key.
    let new_key = format!("new-key-{}", Uuid::new_v4());
    svc.update_by(
        probe_table,
        UpdateBy::by_id(
            probe_uuid,
            obj(json!({ "key": new_key }))?,
            InteractionProps::root(),
        ),
    )
    .await?;

    let cached_auth = cache.get(&auth_key).await?;
    assert_eq!(
        cached_auth.as_deref(),
        Some(PROBE_AUTH_KEY_REVOKED_SENTINEL),
        "rotating Probe.key must write the 'revoked' sentinel immediately"
    );

    let reset_raw = cache
        .get(&reset_key)
        .await?
        .ok_or("expected probe-key-reset entry after key rotation")?;
    let reset_json: Value = serde_json::from_str(&reset_raw)?;
    let expected_old_hash = format!("{:x}", Sha256::digest(old_key.as_bytes()));
    assert_eq!(
        reset_json.get("previousKeyHash").and_then(Value::as_str),
        Some(expected_old_hash.as_str()),
        "probe-key-reset record must carry the SHA-256 digest of the previous key"
    );

    // 2. Updating isGlobalProbe bumps snmp-trap-receiver-users-generation-probe:<id> and revokes auth cache.
    cache
        .set(
            &auth_key,
            "re-cached-new-hash".to_string(),
            Duration::from_secs(120),
        )
        .await?;
    assert!(cache.get(&trap_gen_key).await?.is_none());
    svc.update_by(
        probe_table,
        UpdateBy::by_id(
            probe_uuid,
            obj(json!({ "isGlobalProbe": true }))?,
            InteractionProps::root(),
        ),
    )
    .await?;
    assert_eq!(
        cache.get(&auth_key).await?.as_deref(),
        Some(PROBE_AUTH_KEY_REVOKED_SENTINEL)
    );
    assert!(
        cache.get(&trap_gen_key).await?.is_some(),
        "updating Probe.isGlobalProbe must bump snmp-trap-receiver-users-generation"
    );

    // 3. Connection status flip refreshes Monitor.isAllProbesDisconnectedFromThisMonitor.
    let status = create_row(
        &svc,
        "MonitorStatus",
        json!({
            "projectId": project_id,
            "name": "Operational",
            "color": "#00ff00",
            "isOperationalState": true,
            "priority": 1,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let status_id = id_of(&status)?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "isAllProbesDisconnectedFromThisMonitor", "isNoProbeEnabledOnThisMonitor")
           VALUES ($1, 1, $2, 'ProbeConnMon', $3, 'Website', $4, false, false)"#,
    )
    .bind(monitor_id)
    .bind(Uuid::parse_str(&project_id)?)
    .bind(format!("probe-conn-{}", monitor_id.simple()))
    .bind(Uuid::parse_str(&status_id)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(&project_id)?)
    .bind(monitor_id)
    .bind(probe_uuid)
    .execute(&pool)
    .await?;

    svc.update_by(
        probe_table,
        UpdateBy::by_id(
            probe_uuid,
            obj(json!({ "connectionStatus": "disconnected" }))?,
            InteractionProps::root(),
        ),
    )
    .await?;
    let all_disc: bool = sqlx::query_scalar(
        r#"SELECT "isAllProbesDisconnectedFromThisMonitor" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        all_disc,
        "disconnecting the monitor's only enabled probe must mark isAllProbesDisconnectedFromThisMonitor=true"
    );

    svc.update_by(
        probe_table,
        UpdateBy::by_id(
            probe_uuid,
            obj(json!({ "connectionStatus": "connected" }))?,
            InteractionProps::root(),
        ),
    )
    .await?;
    let all_disc_after: bool = sqlx::query_scalar(
        r#"SELECT "isAllProbesDisconnectedFromThisMonitor" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        !all_disc_after,
        "reconnecting the probe must restore isAllProbesDisconnectedFromThisMonitor=false"
    );

    // 4. Deleting the Probe immediately revokes its cached auth key hash.
    cache
        .set(
            &auth_key,
            "still-cached-hash".to_string(),
            Duration::from_secs(120),
        )
        .await?;
    svc.delete_by(
        probe_table,
        DeleteBy::by_id(probe_uuid, InteractionProps::root()),
    )
    .await?;
    assert_eq!(
        cache.get(&auth_key).await?.as_deref(),
        Some(PROBE_AUTH_KEY_REVOKED_SENTINEL),
        "deleting a Probe must immediately write the 'revoked' sentinel"
    );

    Ok(())
}

#[tokio::test]
async fn incoming_request_secret_hooks_validate_clear_lists_and_evict_policy_cache() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = service_with_cache(&pool, Arc::clone(&cache))?;
    let (project_id, owner_id) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&owner_id, &project_id);
    let secret_table =
        find_table("IncomingRequestSecret").ok_or("missing IncomingRequestSecret")?;
    let policy_key = incoming_request_secret_policy_cache_key(&project_id);

    // 1. Reject short, overlong, whitespace-containing, and non-ASCII custom secretValue.
    for bad_secret in [
        "short-123".to_string(),
        "a".repeat(257),
        "valid secret with space".to_string(),
        "valid-secret-value-\u{2713}".to_string(),
    ] {
        let err = create_row(
            &svc,
            "IncomingRequestSecret",
            json!({
                "projectId": project_id,
                "name": "Bad Secret",
                "secretValue": bad_secret,
            }),
            &owner,
        )
        .await
        .err()
        .ok_or("expected bad secretValue rejection")?;
        assert!(matches!(err, DbError::BadData(_)), "got {err:?}");
    }

    // 2. Reject invalid monitorAccess.
    let err = create_row(
        &svc,
        "IncomingRequestSecret",
        json!({
            "projectId": project_id,
            "name": "Bad Mode",
            "monitorAccess": "UnknownMode",
        }),
        &owner,
    )
    .await
    .err()
    .ok_or("expected invalid monitorAccess rejection")?;
    assert!(matches!(err, DbError::BadData(_)), "got {err:?}");

    // Seed a Monitor and a Label for list-clearing assertions.
    let status = create_row(
        &svc,
        "MonitorStatus",
        json!({
            "projectId": project_id,
            "name": "Up",
            "color": "#00ff00",
            "isOperationalState": true,
            "priority": 1,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let status_id = id_of(&status)?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Incoming Mon', $3, 'Incoming Request', $4)"#,
    )
    .bind(monitor_id)
    .bind(Uuid::parse_str(&project_id)?)
    .bind(format!("inc-mon-{}", monitor_id.simple()))
    .bind(Uuid::parse_str(&status_id)?)
    .execute(&pool)
    .await?;

    let label = create_row(
        &svc,
        "Label",
        json!({
            "projectId": project_id,
            "name": "prod",
            "color": "#ff0000",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let label_id = id_of(&label)?;

    // 3. Create with blank secretValue, omitted monitorAccess, and stale monitors/labels:
    //    generates 64-hex secret, defaults to "All Monitors", drops unused lists, and evicts policy cache.
    cache
        .set(
            &policy_key,
            "stale-policy".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let created = create_row(
        &svc,
        "IncomingRequestSecret",
        json!({
            "projectId": project_id,
            "name": "  Primary Webhook  ",
            "secretValue": "   ",
            "monitors": [{ "_id": monitor_id.to_string() }],
            "labels": [{ "_id": label_id }],
        }),
        &owner,
    )
    .await?;
    let created_id = Uuid::parse_str(&id_of(&created)?)?;
    assert_eq!(
        created.get("name").and_then(Value::as_str),
        Some("Primary Webhook")
    );
    assert_eq!(
        created.get("monitorAccess").and_then(Value::as_str),
        Some("All Monitors")
    );
    let generated_val = created
        .get("secretValue")
        .and_then(Value::as_str)
        .ok_or("expected generated secretValue")?;
    assert_eq!(generated_val.len(), 64);
    assert!(
        cache.get(&policy_key).await?.is_none(),
        "creating IncomingRequestSecret must evict incoming-request-secret-policy-v3 immediately"
    );
    let mon_join_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncomingRequestSecretMonitor" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(created_id)
    .fetch_one(&pool)
    .await?;
    let lbl_join_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncomingRequestSecretLabel" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(created_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(mon_join_count, 0);
    assert_eq!(lbl_join_count, 0);

    // 4. Create Specific Monitors secret, then switch to Monitors With Labels -> clears monitors join rows & evicts policy cache!
    let scoped = create_row(
        &svc,
        "IncomingRequestSecret",
        json!({
            "projectId": project_id,
            "name": "Scoped Secret",
            "secretValue": "  super-strong-custom-secret-value-123  ",
            "monitorAccess": "Specific Monitors",
            "monitors": [{ "_id": monitor_id.to_string() }],
        }),
        &owner,
    )
    .await?;
    let scoped_id = Uuid::parse_str(&id_of(&scoped)?)?;
    let mon_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncomingRequestSecretMonitor" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(scoped_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(mon_before, 1);

    cache
        .set(
            &policy_key,
            "stale-policy-2".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    svc.update_by(
        secret_table,
        UpdateBy::by_id(
            scoped_id,
            obj(json!({
                "monitorAccess": "Monitors With Labels",
                "labels": [{ "_id": label_id }],
            }))?,
            owner.clone(),
        ),
    )
    .await?;
    assert!(
        cache.get(&policy_key).await?.is_none(),
        "updating IncomingRequestSecret must evict incoming-request-secret-policy-v3 immediately"
    );
    let mon_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncomingRequestSecretMonitor" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(scoped_id)
    .fetch_one(&pool)
    .await?;
    let lbl_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncomingRequestSecretLabel" WHERE "incomingRequestSecretId" = $1"#,
    )
    .bind(scoped_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        mon_after, 0,
        "switching to Monitors With Labels must clear monitors list"
    );
    assert_eq!(lbl_after, 1);

    // 5. Deleting a secret evicts incoming-request-secret-policy-v3 immediately.
    cache
        .set(
            &policy_key,
            "stale-policy-3".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    svc.delete_by(secret_table, DeleteBy::by_id(scoped_id, owner))
        .await?;
    assert!(
        cache.get(&policy_key).await?.is_none(),
        "deleting IncomingRequestSecret must evict incoming-request-secret-policy-v3 immediately"
    );

    Ok(())
}
