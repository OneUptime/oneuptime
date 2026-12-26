//! Live PostgreSQL: the NOT NULL columns the schema IR held nullable (#14400), created without
//! a value. A record of an ordered list created without its place goes to the end of its own
//! list, as Node's `DatabaseService` (`ListOrderMaintainer.planCreate`) and its services
//! (`ContiguousOrder.getAppendOrder`) placed it: the 20 `order` and `priority` columns of those
//! lists are NOT NULL with no default, and a create that left one empty would fail in the
//! database. A required setting with a default sent as null takes the default.

use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::cache_generations::{format_cache_key, CACHE_GENERATIONS_PUBSUB_CHANNEL};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(value: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

async fn create(
    svc: &PgService,
    table: &str,
    data: Value,
) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    let table = find_table(table).ok_or(format!("{table} table"))?;
    Ok(svc
        .create(table, obj(data)?, &InteractionProps::root(), Vec::new())
        .await?
        .record)
}

fn id_of(record: &Map<String, Value>) -> Result<String, Box<dyn std::error::Error>> {
    Ok(record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no _id")?
        .to_string())
}

/// The service the API creates records with, with the model hooks.
fn service(pool: &sqlx::PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    ))
}

#[tokio::test]
async fn a_record_created_without_its_place_goes_to_the_end_of_its_own_list() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;

    let project = create(&svc, "Project", json!({ "name": "List Order Project" })).await?;
    let project_id = id_of(&project)?;

    // A project's monitor statuses: one placed at 1, the next one left out goes after it.
    let operational = create(
        &svc,
        "MonitorStatus",
        json!({
            "projectId": project_id,
            "name": "Operational",
            "color": "#22c55e",
            "priority": 1,
            "isOperationalState": true,
        }),
    )
    .await?;
    let degraded = create(
        &svc,
        "MonitorStatus",
        json!({ "projectId": project_id, "name": "Degraded", "color": "#f59e0b" }),
    )
    .await?;
    assert_eq!(operational["priority"], json!(1));
    assert_eq!(degraded["priority"], json!(2));

    // A status page's footer links: left out, or sent as null, each goes last.
    let page = create(
        &svc,
        "StatusPage",
        json!({ "projectId": project_id, "name": "Public" }),
    )
    .await?;
    let page_id = id_of(&page)?;
    let docs = create(
        &svc,
        "StatusPageFooterLink",
        json!({
            "projectId": project_id,
            "statusPageId": page_id,
            "title": "Docs",
            "link": "https://example.com/docs",
        }),
    )
    .await?;
    let terms = create(
        &svc,
        "StatusPageFooterLink",
        json!({
            "projectId": project_id,
            "statusPageId": page_id,
            "title": "Terms",
            "link": "https://example.com/terms",
            "order": null,
        }),
    )
    .await?;
    assert_eq!(docs["order"], json!(1));
    assert_eq!(terms["order"], json!(2));

    // A page's resources are one list per group, and one of those in no group: a resource
    // in no group goes after the others in no group, not after the group's.
    let group = create(
        &svc,
        "StatusPageGroup",
        json!({ "projectId": project_id, "statusPageId": page_id, "name": "APIs" }),
    )
    .await?;
    let group_id = id_of(&group)?;
    assert_eq!(group["order"], json!(1));
    let mut placed = Vec::new();
    for (name, in_group) in [
        ("Auth", true),
        ("Billing", true),
        ("Website", false),
        ("Blog", false),
    ] {
        let monitor = create(
            &svc,
            "Monitor",
            json!({ "projectId": project_id, "name": name, "monitorType": "Manual" }),
        )
        .await?;
        let mut resource = json!({
            "projectId": project_id,
            "statusPageId": page_id,
            "monitorId": id_of(&monitor)?,
            "displayName": name,
        });
        if in_group {
            resource["statusPageGroupId"] = json!(group_id);
        }
        let resource = create(&svc, "StatusPageResource", resource).await?;
        placed.push((name, resource["order"].clone()));
    }
    assert_eq!(
        placed,
        vec![
            ("Auth", json!(1)),
            ("Billing", json!(2)),
            ("Website", json!(1)),
            ("Blog", json!(2)),
        ]
    );
    Ok(())
}

/// `NetworkSite.shouldAlertWhenUnhealthy` is required with a default, NOT NULL, and was the one
/// such column the schema IR held nullable: a null sent for it reached the database, which
/// refused it. Node's `checkRequiredFields` dropped it, and the default applied.
#[tokio::test]
async fn a_required_setting_sent_as_null_takes_its_default() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let project = create(&svc, "Project", json!({ "name": "Network Project" })).await?;
    let site = create(
        &svc,
        "NetworkSite",
        json!({
            "projectId": id_of(&project)?,
            "name": "Head office",
            "shouldAlertWhenUnhealthy": null,
        }),
    )
    .await?;
    let stored: bool = sqlx::query_scalar(
        r#"SELECT "shouldAlertWhenUnhealthy" FROM "NetworkSite" WHERE "_id" = $1::uuid"#,
    )
    .bind(id_of(&site)?)
    .fetch_one(&pool)
    .await?;
    assert!(!stored);
    Ok(())
}

// ============================================================================
// #16630 (R3-T9-04): IoTDeviceCredential Byte-Exact Duplicate Guard,
// Cross-Tenant Fleet Guard, Server-Generated Secret & Generation Cache Bump
// ============================================================================

#[tokio::test]
async fn r3_t9_04_iot_device_credential_duplicate_guard_and_cache_generation_bump() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(1000));
    let mut bump_rx = cache.subscribe(CACHE_GENERATIONS_PUBSUB_CHANNEL).await?;

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(cache.clone()),
    )?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    );

    let proj_a = id_of(&create(&svc, "Project", json!({ "name": "IoT Proj A" })).await?)?;
    let proj_b = id_of(&create(&svc, "Project", json!({ "name": "IoT Proj B" })).await?)?;
    let fleet_a = id_of(
        &create(
            &svc,
            "IoTFleet",
            json!({ "projectId": proj_a, "name": "Fleet A" }),
        )
        .await?,
    )?;
    let fleet_b = id_of(
        &create(
            &svc,
            "IoTFleet",
            json!({ "projectId": proj_b, "name": "Fleet B" }),
        )
        .await?,
    )?;

    let cred_table = find_table("IoTDeviceCredential").ok_or("IoTDeviceCredential table")?;

    // 1. Cross-tenant iotFleetId must be refused.
    let cross_tenant_err = svc
        .create(
            cred_table,
            obj(json!({
                "projectId": proj_a,
                "iotFleetId": fleet_b,
                "externalId": "Sensor-01",
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert!(
        matches!(
            cross_tenant_err,
            Err(DbError::BadData(ref m))
                if m.contains("IoT Fleet not found in this project")
                    || m.contains("not in this project")
        ),
        "expected cross-tenant fleet refusal, got {cross_tenant_err:?}"
    );

    // 2. Create always server-generates secretKey (ignores a caller-supplied one).
    let own_key = "33333333-3333-4333-8333-333333333333";
    let created = create(
        &svc,
        "IoTDeviceCredential",
        json!({
            "projectId": proj_a,
            "iotFleetId": fleet_a,
            "externalId": "Sensor-01",
            "secretKey": own_key,
        }),
    )
    .await?;
    let cred_id = id_of(&created)?;
    let key = &created["secretKey"];
    assert!(
        !key.is_null() && !key.to_string().contains(own_key),
        "secretKey must always be server-generated"
    );

    // 3. Byte-exact duplicate externalId in the same fleet is refused.
    let dup_err = svc
        .create(
            cred_table,
            obj(json!({
                "projectId": proj_a,
                "iotFleetId": fleet_a,
                "externalId": "Sensor-01",
            }))?,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert!(
        matches!(dup_err, Err(DbError::BadData(ref m)) if m.contains("already registered in this fleet")),
        "expected byte-exact duplicate refusal, got {dup_err:?}"
    );

    // 4. Different-case externalId in the same fleet is ALLOWED (case-sensitive device IDs).
    let diff_case = create(
        &svc,
        "IoTDeviceCredential",
        json!({
            "projectId": proj_a,
            "iotFleetId": fleet_a,
            "externalId": "sensor-01",
        }),
    )
    .await?;
    let diff_case_id = id_of(&diff_case)?;

    // 5. Updating isEnabled=false bumps `iot-device-credential-generation` in cache & Pub/Sub.
    let cred_uuid = Uuid::parse_str(&cred_id)?;
    svc.update_by(
        cred_table,
        UpdateBy::by_id(
            cred_uuid,
            obj(json!({ "isEnabled": false }))?,
            InteractionProps::root(),
        ),
    )
    .await?;

    let gen_key = format_cache_key("iot-device-credential-generation", &cred_id.to_lowercase());
    let token_after_update = cache
        .get(&gen_key)
        .await?
        .ok_or("expected generation key in cache after update")?;
    let pub_msg_update = tokio::time::timeout(std::time::Duration::from_secs(2), bump_rx.recv())
        .await?
        .ok_or("expected Pub/Sub bump after update")?;
    let parsed_update: Value = serde_json::from_str(&pub_msg_update)?;
    assert_eq!(parsed_update[0], "iot-device-credential-generation");
    assert_eq!(parsed_update[1], cred_id.to_lowercase());
    assert_eq!(parsed_update[2], token_after_update);

    // 6. Soft-deleting bumps generation to a fresh token.
    svc.delete_by(
        cred_table,
        DeleteBy::by_id(cred_uuid, InteractionProps::root()),
    )
    .await?;
    let token_after_delete = cache
        .get(&gen_key)
        .await?
        .ok_or("expected generation key in cache after delete")?;
    assert_ne!(
        token_after_delete, token_after_update,
        "delete must bump credential generation to a new token"
    );
    let pub_msg_delete = tokio::time::timeout(std::time::Duration::from_secs(2), bump_rx.recv())
        .await?
        .ok_or("expected Pub/Sub bump after delete")?;
    let parsed_delete: Value = serde_json::from_str(&pub_msg_delete)?;
    assert_eq!(parsed_delete[0], "iot-device-credential-generation");
    assert_eq!(parsed_delete[1], cred_id.to_lowercase());
    assert_eq!(parsed_delete[2], token_after_delete);

    // 7. Hard-deleting also bumps generation.
    let diff_case_uuid = Uuid::parse_str(&diff_case_id)?;
    svc.hard_delete_by(
        cred_table,
        DeleteBy::by_id(diff_case_uuid, InteractionProps::root()),
    )
    .await?;
    let hard_key = format_cache_key(
        "iot-device-credential-generation",
        &diff_case_id.to_lowercase(),
    );
    assert!(
        cache.get(&hard_key).await?.is_some(),
        "hard_delete_by must also bump credential generation"
    );

    Ok(())
}
