//! Live PostgreSQL regression tests for Audit Round 3 Track 9 Wave 2 CRUD hooks:
//! - `#16628` (`R3-T9-02`): `InventoryItemHooks`
//! - `#16629` (`R3-T9-03`): `MeasurementHooks` across `AlertMeasurement`, `IncidentMeasurement`,
//!   and `ScheduledMaintenanceMeasurement`
//! - `#16634` (`R3-T9-08`): `ScheduledMaintenanceCustomField`, `NetworkDeviceRole`,
//!   `ScheduledMaintenanceCalendarFeed`, and `StatusPageFooterLink`

use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PermissionScope, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::defaults::SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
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

fn service(pool: &PgPool) -> TestResult<PgService> {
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

fn project_owner(user_id: &str, project_id: &str) -> InteractionProps {
    member_with(
        user_id,
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )
}

/// A member of the project who holds these permissions in it.
fn member_with(
    user_id: &str,
    project_id: &str,
    permissions: Vec<UserPermission>,
) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions,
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
        json!({ "name": format!("R3 T9 {}", Uuid::new_v4().simple()) }),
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

// ============================================================================
// #16628 (R3-T9-02): InventoryItemHooks
// ============================================================================

#[tokio::test]
async fn r3_t9_02_inventory_item_forces_manual_validates_type_and_computes_canonical_key(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let (project_id, user_id) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&user_id, &project_id);

    // 1. Non-root omitting source & entityKey -> source="manual", canonical SHA-256 key, timestamps.
    let created = create_row(
        &svc,
        "InventoryItem",
        json!({
            "projectId": project_id,
            "entityType": " external.service ",
            "displayName": "  Stripe Billing API  ",
        }),
        &owner,
    )
    .await?;
    assert_eq!(created.get("entityType"), Some(&json!("external.service")));
    let expected_preimage =
        format!("{project_id}|external.service|oneuptime.entity.name=stripe billing api");
    let expected_key = hex::encode(Sha256::digest(expected_preimage.as_bytes()))[..16].to_string();
    assert_eq!(created.get("source"), Some(&json!("manual")));
    assert_eq!(
        created.get("displayName"),
        Some(&json!("Stripe Billing API"))
    );
    assert_eq!(created.get("entityKey"), Some(&json!(expected_key)));
    assert_eq!(
        created.get("identifyingAttributes"),
        Some(&json!({ "oneuptime.entity.name": "stripe billing api" }))
    );
    assert!(created.get("firstSeenAt").is_some_and(|v| !v.is_null()));
    assert!(created.get("lastSeenAt").is_some_and(|v| !v.is_null()));

    // 2. Non-root spoofing source="discovered" + forged entityKey -> both overwritten to manual.
    let spoofed = create_row(
        &svc,
        "InventoryItem",
        json!({
            "projectId": project_id,
            "source": "discovered",
            "entityKey": "forged-telemetry-key-0001",
            "entityType": "appliance",
            "displayName": "Branch Firewall",
        }),
        &owner,
    )
    .await?;
    let expected_appliance_preimage =
        format!("{project_id}|appliance|oneuptime.entity.name=branch firewall");
    let expected_appliance_key =
        hex::encode(Sha256::digest(expected_appliance_preimage.as_bytes()))[..16].to_string();
    assert_eq!(spoofed.get("source"), Some(&json!("manual")));
    assert_eq!(
        spoofed.get("entityKey"),
        Some(&json!(expected_appliance_key))
    );

    // 3. Non-root with discovery-only entityType rejected with 400 BadData.
    let bad_type = create_row(
        &svc,
        "InventoryItem",
        json!({
            "projectId": project_id,
            "source": "discovered",
            "entityKey": "forged-svc-key",
            "entityType": "service",
            "displayName": "Checkout",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(bad_type, Err(DbError::BadData(ref msg)) if msg.contains("discovered automatically and cannot be created manually")),
        "expected BadData for discovery-only entityType, got: {bad_type:?}"
    );

    // 4. Non-root missing displayName rejected with 400 BadData.
    let missing_name = create_row(
        &svc,
        "InventoryItem",
        json!({
            "projectId": project_id,
            "entityType": "external.database",
            "displayName": "   ",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(missing_name, Err(DbError::BadData(ref msg)) if msg.contains("Name is required for a manually created entity")),
        "expected BadData for blank displayName, got: {missing_name:?}"
    );

    // 5. Root create with source="discovered" and explicit entityKey succeeds unchanged.
    let discovered = create_row(
        &svc,
        "InventoryItem",
        json!({
            "projectId": project_id,
            "source": "discovered",
            "entityType": "service",
            "entityKey": "0123456789abcdef",
            "displayName": "payments-svc",
        }),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(discovered.get("source"), Some(&json!("discovered")));
    assert_eq!(
        discovered.get("entityKey"),
        Some(&json!("0123456789abcdef"))
    );
    Ok(())
}

// ============================================================================
// #16629 (R3-T9-03): MeasurementHooks (Alert, Incident, ScheduledMaintenance)
// ============================================================================

struct MeasurementCase {
    table: &'static str,
    prefix: &'static str,
    state_table: &'static str,
    start_state_col: &'static str,
    end_state_col: &'static str,
    aliased_pair: (&'static str, &'static str),
    valid_timestamp_pair: (&'static str, &'static str),
    alt_start_anchor: &'static str,
}

const MEASUREMENT_CASES: &[MeasurementCase] = &[
    MeasurementCase {
        table: "AlertMeasurement",
        prefix: "oneuptime.alert.measurement.",
        state_table: "AlertState",
        start_state_col: "startAlertStateId",
        end_state_col: "endAlertStateId",
        aliased_pair: ("Created At", "Timeline Start"),
        valid_timestamp_pair: ("Impact Started At", "Created At"),
        alt_start_anchor: "First Paged At",
    },
    MeasurementCase {
        table: "IncidentMeasurement",
        prefix: "oneuptime.incident.measurement.",
        state_table: "IncidentState",
        start_state_col: "startIncidentStateId",
        end_state_col: "endIncidentStateId",
        aliased_pair: ("Declared At", "Timeline Start"),
        valid_timestamp_pair: ("Impact Started At", "Declared At"),
        alt_start_anchor: "Created At",
    },
    MeasurementCase {
        table: "ScheduledMaintenanceMeasurement",
        prefix: "oneuptime.scheduled-maintenance.measurement.",
        state_table: "ScheduledMaintenanceState",
        start_state_col: "startScheduledMaintenanceStateId",
        end_state_col: "endScheduledMaintenanceStateId",
        aliased_pair: ("Created At", "Timeline Start"),
        valid_timestamp_pair: ("Scheduled Starts At", "Scheduled Ends At"),
        alt_start_anchor: "Created At",
    },
];

#[tokio::test]
async fn r3_t9_03_measurements_guard_builtins_validate_anchors_and_reset_backfill_on_definition_edit(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let (project_id, user_id) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&user_id, &project_id);

    // Second project to verify cross-project state ID rejection.
    let (other_project_id, _) = seed_project_and_owner(&pool, &svc).await?;

    for case in MEASUREMENT_CASES {
        let table = find_table(case.table).ok_or("measurement table")?;
        let state_1 = create_row(
            &svc,
            case.state_table,
            json!({
                "projectId": project_id,
                "name": format!("First {}", case.table),
                "color": "#ef4444",
                "order": 1,
            }),
            &InteractionProps::root(),
        )
        .await?;
        let state_1_id = id_of(&state_1)?;

        let state_2 = create_row(
            &svc,
            case.state_table,
            json!({
                "projectId": project_id,
                "name": format!("Second {}", case.table),
                "color": "#22c55e",
                "order": 2,
            }),
            &InteractionProps::root(),
        )
        .await?;
        let state_2_id = id_of(&state_2)?;

        let foreign_state = create_row(
            &svc,
            case.state_table,
            json!({
                "projectId": other_project_id,
                "name": format!("Foreign {}", case.table),
                "color": "#3b82f6",
                "order": 3,
            }),
            &InteractionProps::root(),
        )
        .await?;
        let foreign_state_id = id_of(&foreign_state)?;

        // 1. Aliased identical timestamp anchors rejected.
        let alias_err = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Zero Duration",
                "startAnchorType": case.aliased_pair.0,
                "endAnchorType": case.aliased_pair.1,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await;
        assert!(
            matches!(alias_err, Err(DbError::BadData(ref msg)) if msg.contains("starts and ends at the same point")),
            "{}: expected BadData for aliased anchors, got: {alias_err:?}",
            case.table
        );

        // 2. Reversed state order rejected.
        let reversed_err = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Backwards States",
                "startAnchorType": "State Entered",
                "endAnchorType": "State Entered",
                case.start_state_col: state_2_id,
                case.end_state_col: state_1_id,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await;
        assert!(
            matches!(reversed_err, Err(DbError::BadData(ref msg)) if msg.contains("comes before")),
            "{}: expected BadData for reversed state order, got: {reversed_err:?}",
            case.table
        );

        // 3. Cross-project state ID rejected.
        let foreign_err = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Cross Project State",
                "startAnchorType": "State Entered",
                "endAnchorType": "State Entered",
                case.start_state_col: state_1_id,
                case.end_state_col: foreign_state_id,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await;
        assert!(
            matches!(foreign_err, Err(DbError::BadData(_))),
            "{}: expected BadData for cross-project state, got: {foreign_err:?}",
            case.table
        );

        // 4. Valid non-root create assigns unique key, metricName, and backfillRequestedAt.
        let m1 = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Time to Respond",
                "startAnchorType": case.valid_timestamp_pair.0,
                "endAnchorType": case.valid_timestamp_pair.1,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await?;
        let m1_id = Uuid::parse_str(&id_of(&m1)?)?;
        assert_eq!(m1.get("key"), Some(&json!("time-to-respond")));
        assert_eq!(
            m1.get("metricName"),
            Some(&json!(format!("{}time-to-respond", case.prefix)))
        );
        assert!(m1.get("backfillRequestedAt").is_some_and(|v| !v.is_null()));

        // Second create with a distinct name that normalizes to the same key deduplicates to time-to-respond-2.
        let m2 = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Time-to-Respond!",
                "startAnchorType": "State Entered",
                "endAnchorType": "State Entered",
                case.start_state_col: state_1_id,
                case.end_state_col: state_2_id,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await?;
        assert_eq!(m2.get("key"), Some(&json!("time-to-respond-2")));

        // Duplicate explicit key is rejected.
        let dup_key = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Duplicate Key",
                "key": "time-to-respond",
                "startAnchorType": case.valid_timestamp_pair.0,
                "endAnchorType": case.valid_timestamp_pair.1,
                "unit": "Seconds",
            }),
            &owner,
        )
        .await;
        assert!(
            matches!(dup_key, Err(DbError::BadData(ref msg)) if msg.contains("already has the key")),
            "{}: expected duplicate key rejection, got: {dup_key:?}",
            case.table
        );

        // 5. Mark m1 as already backfilled in Postgres, then verify non-definition update preserves
        // backfill cursor while definition update resets backfill via on_update_permitted (non-root!).
        let cursor_id = Uuid::new_v4();
        let set_cursor_sql = format!(
            r#"UPDATE "{}" SET
                   "backfillRequestedAt" = '2025-01-01T00:00:00Z'::timestamptz,
                   "backfillCursorCreatedAt" = '2025-01-02T00:00:00Z'::timestamptz,
                   "backfillCursorId" = $1,
                   "backfillCompletedAt" = '2025-01-03T00:00:00Z'::timestamptz
               WHERE "_id" = $2"#,
            case.table
        );
        sqlx::query(sqlx::AssertSqlSafe(set_cursor_sql))
            .bind(cursor_id)
            .bind(m1_id)
            .execute(&pool)
            .await?;

        // Non-definition edit (description only) must preserve backfill fields.
        svc.update_by(
            table,
            UpdateBy::by_id(
                m1_id,
                obj(json!({ "description": "Updated wording only" }))?,
                owner.clone(),
            ),
        )
        .await?;

        let read_backfill_sql = format!(
            r#"SELECT "backfillRequestedAt"::text, "backfillCursorCreatedAt"::text,
                      "backfillCursorId", "backfillCompletedAt"::text
               FROM "{}" WHERE "_id" = $1"#,
            case.table
        );
        let (req_before, cur_ts_before, cur_id_before, done_before): (
            Option<String>,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        ) = sqlx::query_as(sqlx::AssertSqlSafe(read_backfill_sql.clone()))
            .bind(m1_id)
            .fetch_one(&pool)
            .await?;
        assert!(cur_ts_before.is_some());
        assert_eq!(cur_id_before, Some(cursor_id));
        assert!(done_before.is_some());

        // Sending unchanged definition values alongside a rename must also NOT reset backfill.
        svc.update_by(
            table,
            UpdateBy::by_id(
                m1_id,
                obj(json!({
                    "name": "Time to Respond (Renamed)",
                    "unit": "Seconds",
                    "startAnchorType": case.valid_timestamp_pair.0,
                    "endAnchorType": case.valid_timestamp_pair.1,
                }))?,
                owner.clone(),
            ),
        )
        .await?;
        let (_, _, cur_id_after_noop, done_after_noop): (
            Option<String>,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        ) = sqlx::query_as(sqlx::AssertSqlSafe(read_backfill_sql.clone()))
            .bind(m1_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(cur_id_after_noop, Some(cursor_id));
        assert!(done_after_noop.is_some());

        // Invalid anchor update (making start == end) must be rejected before write.
        let bad_update = svc
            .update_by(
                table,
                UpdateBy::by_id(
                    m1_id,
                    obj(json!({ "startAnchorType": case.valid_timestamp_pair.1 }))?,
                    owner.clone(),
                ),
            )
            .await;
        assert!(
            matches!(bad_update, Err(DbError::BadData(ref msg)) if msg.contains("starts and ends at the same point")),
            "{}: expected BadData on invalid anchor update, got: {bad_update:?}",
            case.table
        );

        // Changing unit / startAnchorType as non-root ProjectOwner must succeed and reset backfill.
        svc.update_by(
            table,
            UpdateBy::by_id(
                m1_id,
                obj(json!({
                    "startAnchorType": case.alt_start_anchor,
                    "unit": "Minutes",
                }))?,
                owner.clone(),
            ),
        )
        .await?;
        let (req_after, cur_ts_after, cur_id_after, done_after): (
            Option<String>,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        ) = sqlx::query_as(sqlx::AssertSqlSafe(read_backfill_sql))
            .bind(m1_id)
            .fetch_one(&pool)
            .await?;
        assert_ne!(req_after, req_before);
        assert!(req_after.is_some());
        assert_eq!(cur_ts_after, None);
        assert_eq!(cur_id_after, None);
        assert_eq!(done_after, None);

        // 6. Built-in measurement (isSystemDefined = true) cannot be deleted.
        let builtin = create_row(
            &svc,
            case.table,
            json!({
                "projectId": project_id,
                "name": "Built-in MTTR",
                "key": "builtin-mttr",
                "isSystemDefined": true,
                "startAnchorType": case.valid_timestamp_pair.0,
                "endAnchorType": case.valid_timestamp_pair.1,
                "unit": "Seconds",
            }),
            &InteractionProps::root(),
        )
        .await?;
        let builtin_id = Uuid::parse_str(&id_of(&builtin)?)?;

        let del_builtin = svc
            .delete_by(table, DeleteBy::by_id(builtin_id, owner.clone()))
            .await;
        assert!(
            matches!(
                del_builtin,
                Err(DbError::BadData(ref msg))
                    if msg == "\"Built-in MTTR\" is a built-in measurement and cannot be deleted. Disable it instead."
            ),
            "{}: expected built-in delete refusal, got: {del_builtin:?}",
            case.table
        );

        // Non-built-in measurement CAN be deleted.
        svc.delete_by(table, DeleteBy::by_id(m1_id, owner.clone()))
            .await?;
    }

    Ok(())
}

/// Records are measured again where the states a measurement starts and ends at are others, and
/// not where a save names the ones it has.
#[tokio::test]
async fn a_measurement_that_ends_at_another_state_measures_every_record_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = service(&pool)?;
    let (project, user) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&user, &project);
    for case in MEASUREMENT_CASES {
        let table = find_table(case.table).ok_or("measurement table")?;
        let root = InteractionProps::root();
        let mut states = Vec::new();
        for order in 1..=3 {
            let state = json!({
                "projectId": project, "name": format!("Step {order}"), "color": "#ef4444", "order": order,
            });
            states.push(id_of(
                &create_row(&svc, case.state_table, state, &root).await?,
            )?);
        }
        let from_to = |from: usize, to: usize| json!({ case.start_state_col: states[from], case.end_state_col: states[to] });
        let mut measurement = obj(from_to(0, 1))?;
        measurement.extend(obj(json!({
            "projectId": project, "name": "Time to act", "unit": "Seconds",
            "startAnchorType": "State Entered", "endAnchorType": "State Entered",
        }))?);
        let measurement = create_row(&svc, case.table, Value::Object(measurement), &owner).await?;
        let id = Uuid::parse_str(&id_of(&measurement)?)?;
        for (states, measured_again) in [
            (from_to(0, 1), false),
            (from_to(0, 2), true),
            (from_to(1, 2), true),
            (
                json!({ case.end_state_col: states[2].to_uppercase() }),
                false,
            ),
        ] {
            let measured = format!(
                r#"UPDATE "{}" SET "backfillCompletedAt" = now() WHERE "_id" = $1"#,
                case.table
            );
            sqlx::query(sqlx::AssertSqlSafe(measured))
                .bind(id)
                .execute(&pool)
                .await?;
            let save = UpdateBy::by_id(id, obj(states.clone())?, owner.clone());
            svc.update_by(table, save).await?;
            let to_measure = format!(
                r#"SELECT "backfillCompletedAt" IS NULL FROM "{}" WHERE "_id" = $1"#,
                case.table
            );
            let to_measure: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(to_measure))
                .bind(id)
                .fetch_one(&pool)
                .await?;
            assert_eq!(to_measure, measured_again, "{}: {states}", case.table);
        }
    }
    Ok(())
}

// ============================================================================
// #16634 (R3-T9-08): ScheduledMaintenanceCustomField, NetworkDeviceRole,
// ScheduledMaintenanceCalendarFeed, StatusPageFooterLink
// ============================================================================

#[tokio::test]
async fn r3_t9_08_scheduled_maintenance_custom_field_validates_mapping_and_backfills() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let (project_id, user_id) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&user_id, &project_id);

    // Seed Monitor custom fields: Text "OwnerTeam" and Dropdown "Region".
    create_row(
        &svc,
        "MonitorCustomField",
        json!({
            "projectId": project_id,
            "name": "OwnerTeam",
            "customFieldType": "Text",
        }),
        &owner,
    )
    .await?;
    create_row(
        &svc,
        "MonitorCustomField",
        json!({
            "projectId": project_id,
            "name": "Region",
            "customFieldType": "Dropdown",
            "dropdownOptions": "us-east\neu-west",
        }),
        &owner,
    )
    .await?;

    // Non-mappable definition table rejects mapFromResourceType.
    let unsupported_err = create_row(
        &svc,
        "MonitorCustomField",
        json!({
            "projectId": project_id,
            "name": "BadMap",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "OwnerTeam",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(unsupported_err, Err(DbError::BadData(ref msg)) if msg.contains("cannot take their value from another resource")),
        "expected unsupported table refusal, got: {unsupported_err:?}"
    );

    // Missing source field rejected.
    let missing_src = create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "Mapped Missing",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "DoesNotExist",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(missing_src, Err(DbError::BadData(ref msg)) if msg.contains("does not have a custom field called \"DoesNotExist\"")),
        "expected missing source field refusal, got: {missing_src:?}"
    );

    // Type mismatch rejected.
    let mismatch_type = create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "Wrong Type",
            "customFieldType": "Number",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "OwnerTeam",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(mismatch_type, Err(DbError::BadData(ref msg)) if msg.contains("Map from a field of the same type")),
        "expected type mismatch refusal, got: {mismatch_type:?}"
    );

    // Dropdown missing source option rejected on create.
    let missing_opt = create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "Mapped Region",
            "customFieldType": "Dropdown",
            "dropdownOptions": "us-east",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "Region",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(missing_opt, Err(DbError::BadData(ref msg)) if msg.contains("\"eu-west\"")),
        "expected missing dropdown option refusal, got: {missing_opt:?}"
    );

    // Seed Monitor + ScheduledMaintenance + join row BEFORE creating mapped custom field.
    let monitor_status = create_row(
        &svc,
        "MonitorStatus",
        json!({
            "projectId": project_id,
            "name": "Operational",
            "color": "#22c55e",
            "priority": 1,
            "isOperationalState": true,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let monitor = create_row(
        &svc,
        "Monitor",
        json!({
            "projectId": project_id,
            "name": "Checkout API",
            "monitorType": "Manual",
            "currentMonitorStatusId": id_of(&monitor_status)?,
            "customFields": { "OwnerTeam": "Platform", "Region": "eu-west" },
        }),
        &InteractionProps::root(),
    )
    .await?;
    let monitor_id = Uuid::parse_str(&id_of(&monitor)?)?;

    let sm_state = create_row(
        &svc,
        "ScheduledMaintenanceState",
        json!({
            "projectId": project_id,
            "name": "Scheduled",
            "color": "#3b82f6",
            "order": 1,
            "isScheduledState": true,
        }),
        &InteractionProps::root(),
    )
    .await?;
    let sm = create_row(
        &svc,
        "ScheduledMaintenance",
        json!({
            "projectId": project_id,
            "title": "DB Upgrade",
            "startsAt": "2026-06-01T00:00:00Z",
            "endsAt": "2026-06-01T02:00:00Z",
            "currentScheduledMaintenanceStateId": id_of(&sm_state)?,
            "customFields": { "ManualNote": "keep-me" },
        }),
        &InteractionProps::root(),
    )
    .await?;
    let sm_id = Uuid::parse_str(&id_of(&sm)?)?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Valid create of mapped ScheduledMaintenanceCustomField triggers backfill!
    let created_cf = create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "Responsible Team",
            "customFieldType": "Text",
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "OwnerTeam",
        }),
        &owner,
    )
    .await?;
    let cf_id = Uuid::parse_str(&id_of(&created_cf)?)?;

    let (cf_after_create,): (Option<Value>,) =
        sqlx::query_as(r#"SELECT "customFields" FROM "ScheduledMaintenance" WHERE "_id" = $1"#)
            .bind(sm_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        cf_after_create,
        Some(json!({ "ManualNote": "keep-me", "Responsible Team": "Platform" }))
    );

    // Valid Dropdown field created unmapped, then updated to map from Region -> backfills & blocks narrowing options!
    let dropdown_cf = create_row(
        &svc,
        "ScheduledMaintenanceCustomField",
        json!({
            "projectId": project_id,
            "name": "Target Region",
            "customFieldType": "Dropdown",
            "dropdownOptions": "us-east\neu-west\nap-south",
        }),
        &owner,
    )
    .await?;
    let dropdown_cf_id = Uuid::parse_str(&id_of(&dropdown_cf)?)?;
    let sm_cf_table = find_table("ScheduledMaintenanceCustomField").ok_or("sm cf table")?;

    svc.update_by(
        sm_cf_table,
        UpdateBy::by_id(
            dropdown_cf_id,
            obj(json!({
                "mapFromResourceType": "Monitor",
                "mapFromCustomFieldName": "Region",
            }))?,
            owner.clone(),
        ),
    )
    .await?;

    let (cf_after_update,): (Option<Value>,) =
        sqlx::query_as(r#"SELECT "customFields" FROM "ScheduledMaintenance" WHERE "_id" = $1"#)
            .bind(sm_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        cf_after_update,
        Some(json!({
            "ManualNote": "keep-me",
            "Responsible Team": "Platform",
            "Target Region": "eu-west",
        }))
    );

    // Narrowing dropdownOptions so it drops "eu-west" must be rejected on update!
    let narrow_err = svc
        .update_by(
            sm_cf_table,
            UpdateBy::by_id(
                dropdown_cf_id,
                obj(json!({ "dropdownOptions": "us-east" }))?,
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(narrow_err, Err(DbError::BadData(ref msg)) if msg.contains("\"eu-west\"")),
        "expected BadData when narrowing mapped dropdown options, got: {narrow_err:?}"
    );

    // Clearing mapFromResourceType to "" clears BOTH mapping columns cleanly.
    svc.update_by(
        sm_cf_table,
        UpdateBy::by_id(
            cf_id,
            obj(json!({ "mapFromResourceType": "" }))?,
            owner.clone(),
        ),
    )
    .await?;
    let (res_col, fld_col): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "mapFromResourceType", "mapFromCustomFieldName"
           FROM "ScheduledMaintenanceCustomField" WHERE "_id" = $1"#,
    )
    .bind(cf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(res_col, None);
    assert_eq!(fld_col, None);

    Ok(())
}

#[tokio::test]
async fn r3_t9_08_network_device_role_calendar_feed_and_footer_link_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let (project_id, user_id) = seed_project_and_owner(&pool, &svc).await?;
    let owner = project_owner(&user_id, &project_id);

    // --- 1. NetworkDeviceRole: icon normalization + root-scoped unique lowerCamelCase key ---
    let role_table = find_table("NetworkDeviceRole").ok_or("NetworkDeviceRole")?;
    let bad_icon = create_row(
        &svc,
        "NetworkDeviceRole",
        json!({
            "projectId": project_id,
            "name": "Spaceship",
            "topologyIcon": "spaceship",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(bad_icon, Err(DbError::BadData(ref msg)) if msg.contains("is not a device role icon")),
        "expected invalid icon refusal, got: {bad_icon:?}"
    );

    let role1 = create_row(
        &svc,
        "NetworkDeviceRole",
        json!({
            "projectId": project_id,
            "name": "PoS Terminal",
            "topologyIcon": "  POS-Terminal ",
        }),
        &owner,
    )
    .await?;
    let role1_id = Uuid::parse_str(&id_of(&role1)?)?;
    assert_eq!(role1.get("key"), Some(&json!("posTerminal")));
    assert_eq!(role1.get("topologyIcon"), Some(&json!("pos-terminal")));

    // Second role whose name derives the same key gets numeric suffix "posTerminal2".
    let role2 = create_row(
        &svc,
        "NetworkDeviceRole",
        json!({
            "projectId": project_id,
            "name": "pos-terminal",
            "topologyIcon": "Kiosk",
        }),
        &owner,
    )
    .await?;
    assert_eq!(role2.get("key"), Some(&json!("posTerminal2")));
    assert_eq!(role2.get("topologyIcon"), Some(&json!("kiosk")));

    // Update icon: invalid rejected, empty string clears to null.
    let bad_icon_update = svc
        .update_by(
            role_table,
            UpdateBy::by_id(
                role1_id,
                obj(json!({ "topologyIcon": "not-an-icon" }))?,
                owner.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_icon_update, Err(DbError::BadData(_))));

    svc.update_by(
        role_table,
        UpdateBy::by_id(
            role1_id,
            obj(json!({ "topologyIcon": "   " }))?,
            owner.clone(),
        ),
    )
    .await?;
    let (cleared_icon,): (Option<String>,) =
        sqlx::query_as(r#"SELECT "topologyIcon" FROM "NetworkDeviceRole" WHERE "_id" = $1"#)
            .bind(role1_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_icon, None);

    // --- 2. ScheduledMaintenanceCalendarFeed: singleton + server-minted token/hash/hint ---
    // Nobody may read the token, so nobody has one to send (#17081). A server admin's is replaced.
    let forged = "Z".repeat(43);
    let with_token = json!({ "projectId": project_id, "isEnabled": true, "token": forged });
    let refused = create_row(
        &svc,
        "ScheduledMaintenanceCalendarFeed",
        with_token.clone(),
        &owner,
    )
    .await;
    assert!(
        matches!(refused, Err(DbError::BadData(ref why)) if why.starts_with("User is not allowed to create on token column")),
        "{refused:?}"
    );
    let feed = create_row(
        &svc,
        "ScheduledMaintenanceCalendarFeed",
        with_token,
        &InteractionProps::master_admin(Some(user_id.clone())),
    )
    .await?;
    let feed_id = Uuid::parse_str(&id_of(&feed)?)?;
    let (stored_token_hash, stored_hint, rotated_at): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "tokenHash", "tokenHint", "rotatedAt"::text
               FROM "ScheduledMaintenanceCalendarFeed" WHERE "_id" = $1"#,
        )
        .bind(feed_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(stored_token_hash.len(), 64);
    assert_ne!(
        stored_token_hash,
        hex::encode(Sha256::digest(forged.as_bytes()))
    );
    assert_eq!(stored_hint.as_deref().map(str::len), Some(4));
    assert!(rotated_at.is_some());

    // Second feed for the same project refused with Node's exact message.
    let dup_feed = create_row(
        &svc,
        "ScheduledMaintenanceCalendarFeed",
        json!({ "projectId": project_id, "isEnabled": true }),
        &owner,
    )
    .await;
    assert!(
        matches!(
            dup_feed,
            Err(DbError::BadData(ref msg))
                if msg == SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE
        ),
        "expected singleton feed refusal, got: {dup_feed:?}"
    );

    // --- 3. StatusPageFooterLink: statusPageId required + non-root delete requires _id ---
    let footer_table = find_table("StatusPageFooterLink").ok_or("StatusPageFooterLink")?;
    let missing_page = create_row(
        &svc,
        "StatusPageFooterLink",
        json!({
            "projectId": project_id,
            "title": "Orphan Link",
            "link": "https://example.com",
        }),
        &owner,
    )
    .await;
    assert!(
        matches!(missing_page, Err(DbError::BadData(ref msg)) if msg == "statusPageId is required"),
        "expected statusPageId required refusal, got: {missing_page:?}"
    );

    let page = create_row(
        &svc,
        "StatusPage",
        json!({ "projectId": project_id, "name": "Footer Test Page" }),
        &InteractionProps::root(),
    )
    .await?;
    let page_id = id_of(&page)?;

    let link = create_row(
        &svc,
        "StatusPageFooterLink",
        json!({
            "projectId": project_id,
            "statusPageId": page_id,
            "title": "Status Docs",
            "link": "https://example.com/docs",
        }),
        &owner,
    )
    .await?;
    let link_id = Uuid::parse_str(&id_of(&link)?)?;

    let link2 = create_row(
        &svc,
        "StatusPageFooterLink",
        json!({
            "projectId": project_id,
            "statusPageId": page_id,
            "title": "Privacy Policy",
            "link": "https://example.com/privacy",
        }),
        &owner,
    )
    .await?;
    let link2_id = Uuid::parse_str(&id_of(&link2)?)?;

    // Non-root delete without _id across multiple links is refused to prevent accidental mass-delete.
    let mass_delete = svc
        .delete_by(
            footer_table,
            DeleteBy::new(obj(json!({ "statusPageId": page_id }))?, owner.clone()),
        )
        .await;
    assert!(
        matches!(
            mass_delete,
            Err(DbError::BadData(ref msg))
                if msg == "_id should be present when deleting status page footer link. Please try the delete with objectId"
        ),
        "expected _id required on non-root delete, got: {mass_delete:?}"
    );

    // Both links still exist!
    let (remaining,): (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*) FROM "StatusPageFooterLink"
           WHERE "statusPageId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&page_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining, 2);

    // Non-root delete WITH _id succeeds and leaves the sibling link intact.
    svc.delete_by(footer_table, DeleteBy::by_id(link_id, owner))
        .await?;
    let (after_del,): (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*) FROM "StatusPageFooterLink"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(link_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_del, 0);
    let (sibling_left,): (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*) FROM "StatusPageFooterLink"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(link2_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sibling_left, 1);

    Ok(())
}

/// The maintenance calendar link shows every event of the project, so whoever reads only some of
/// them neither publishes it nor switches it back on, as the page's own Publish and Rotate refuse
/// them; they still switch it off.
#[tokio::test]
async fn the_maintenance_calendar_link_is_switched_on_only_by_who_reads_every_event() -> TestResult
{
    const FEED: &str = "ScheduledMaintenanceCalendarFeed";
    const LABEL: &str = "77777777-7777-4777-8777-777777777777";
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let (project_id, user_id) = seed_project_and_owner(&pool, &svc).await?;
    let table = find_table(FEED).ok_or(FEED)?;
    let allow = UserPermission::allow;
    let holding = |rows: &[UserPermission]| member_with(&user_id, &project_id, rows.to_vec());
    let whole = || holding(&[allow("ScheduledMaintenanceMember")]);
    let narrower = [
        vec![allow("ScheduledMaintenanceMember").with_labels([LABEL])],
        vec![allow("ScheduledMaintenanceMember").with_scope(PermissionScope::Owned)],
        // Some events are kept from them by a team's block.
        vec![
            allow("ScheduledMaintenanceMember"),
            UserPermission::block("ReadProjectScheduledMaintenance").with_labels([LABEL]),
        ],
    ];
    let reads_none = [vec![allow("CreateProjectScheduledMaintenance")]];
    let refusal = DbError::NotAuthorized(
        "You must be able to read every scheduled maintenance in the project to manage its calendar link."
            .to_string(),
    );
    let switch = |feed: Uuid, on: Value, props: InteractionProps| {
        let svc = &svc;
        async move {
            let data = Map::from_iter([("isEnabled".to_string(), on)]);
            svc.update_one_by_id(table, feed, data, None, &props)
                .await
                .err()
        }
    };
    let is_enabled = || {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "isEnabled" FROM "ScheduledMaintenanceCalendarFeed""#,
        )
        .fetch_optional(&pool)
    };

    for rows in narrower.iter().chain(&reads_none) {
        let created = create_row(&svc, FEED, json!({}), &holding(rows)).await;
        assert_eq!(created.err(), Some(refusal.clone()), "{rows:?}");
    }
    assert_eq!(is_enabled().await?, None);
    let created = create_row(&svc, FEED, json!({}), &whole()).await?;
    let feed = Uuid::parse_str(&id_of(&created)?)?;
    assert_eq!(is_enabled().await?, Some(true));

    for rows in &narrower {
        assert_eq!(
            switch(feed, json!(false), holding(rows)).await,
            None,
            "{rows:?}"
        );
        for on in [json!(true), json!("true")] {
            assert_eq!(
                switch(feed, on.clone(), holding(rows)).await,
                Some(refusal.clone()),
                "{rows:?} {on}"
            );
        }
        assert_eq!(is_enabled().await?, Some(false));

        assert_eq!(switch(feed, json!(true), whole()).await, None);
        assert_eq!(is_enabled().await?, Some(true));
    }

    // OneUptime itself and a server admin are held to no read.
    for props in [
        InteractionProps::root(),
        InteractionProps::master_admin(Some(user_id.clone())),
    ] {
        assert_eq!(switch(feed, json!(true), props).await, None);
    }
    Ok(())
}

/// Concurrent creates of `StatusPageHeaderLink` (cap 3), `StatusPagePrivateUser` (unique per
/// page and email), and `ApiKeyPermission` (unique per key and permission) serialize under
/// transaction-scoped advisory locks (#21704).
#[tokio::test]
async fn concurrent_header_links_private_users_and_api_key_permissions_respect_limits() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = Arc::new(service(&pool)?);

    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1::uuid, 1, 'Lock Test Project', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("lock-proj-{}", &project_id[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           VALUES ($1::uuid, 1, 'Owner', $2, $3, true)"#,
    )
    .bind(&user_id)
    .bind(format!("owner-{}@example.com", &user_id[..8]))
    .bind(format!("owner-{}", &user_id[..8]))
    .execute(&pool)
    .await?;
    let owner = project_owner(&user_id, &project_id);

    let page = create_row(
        &svc,
        "StatusPage",
        json!({ "projectId": project_id, "name": "Race Status Page" }),
        &InteractionProps::root(),
    )
    .await?;
    let page_id = id_of(&page)?;

    // 1. 12 concurrent StatusPageHeaderLink creates -> exactly 3 succeed, 9 refused.
    let header_table = find_table("StatusPageHeaderLink").ok_or("StatusPageHeaderLink")?;
    let barrier = Arc::new(tokio::sync::Barrier::new(12));
    let mut set = tokio::task::JoinSet::new();
    for idx in 0..12 {
        let svc = Arc::clone(&svc);
        let owner = owner.clone();
        let barrier = Arc::clone(&barrier);
        let project_id = project_id.clone();
        let page_id = page_id.clone();
        set.spawn(async move {
            barrier.wait().await;
            let data = json!({
                "projectId": project_id,
                "statusPageId": page_id,
                "title": format!("Link {idx}"),
                "link": format!("https://example.com/h/{idx}"),
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            svc.create(header_table, data, &owner, Vec::new()).await
        });
    }
    let mut header_ok = 0usize;
    let mut header_refused = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => header_ok += 1,
            Err(DbError::BadData(ref msg))
                if msg == "This status page cannot have more than 3 header links" =>
            {
                header_refused += 1;
            }
            Err(other) => return Err(format!("unexpected header link error: {other:?}").into()),
        }
    }
    assert_eq!((header_ok, header_refused), (3, 9));
    let header_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageHeaderLink"
           WHERE "statusPageId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&page_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(header_rows, 3);

    // 2. 8 concurrent StatusPagePrivateUser creates with the same email -> 1 row.
    let private_user_table = find_table("StatusPagePrivateUser").ok_or("StatusPagePrivateUser")?;
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let svc = Arc::clone(&svc);
        let owner = owner.clone();
        let barrier = Arc::clone(&barrier);
        let project_id = project_id.clone();
        let page_id = page_id.clone();
        set.spawn(async move {
            barrier.wait().await;
            let data = json!({
                "projectId": project_id,
                "statusPageId": page_id,
                "email": "Reader@Example.com",
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            svc.create(private_user_table, data, &owner, Vec::new())
                .await
        });
    }
    let mut reader_ok = 0usize;
    let mut reader_refused = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => reader_ok += 1,
            Err(DbError::BadData(ref msg))
                if msg == "This user is already invited to this status page." =>
            {
                reader_refused += 1;
            }
            Err(other) => return Err(format!("unexpected private user error: {other:?}").into()),
        }
    }
    assert_eq!((reader_ok, reader_refused), (1, 7));
    let reader_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPagePrivateUser"
           WHERE "statusPageId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&page_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(reader_rows, 1);

    // 3. 8 concurrent ApiKeyPermission creates for the same (apiKeyId, permission) -> 1 row.
    let api_key_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1::uuid, 1, $2::uuid, 'Race Key', $3, $4, now() + interval '30 days')"#,
    )
    .bind(&api_key_id)
    .bind(&project_id)
    .bind(format!("race-key-{}", &api_key_id[..8]))
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;
    let akp_table = find_table("ApiKeyPermission").ok_or("ApiKeyPermission")?;
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let svc = Arc::clone(&svc);
        let owner = owner.clone();
        let barrier = Arc::clone(&barrier);
        let project_id = project_id.clone();
        let api_key_id = api_key_id.clone();
        set.spawn(async move {
            barrier.wait().await;
            let data = json!({
                "projectId": project_id,
                "apiKeyId": api_key_id,
                "permission": "ReadProjectMonitor",
                "isBlockPermission": false,
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            svc.create(akp_table, data, &owner, Vec::new()).await
        });
    }
    let mut akp_ok = 0usize;
    let mut akp_refused = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => akp_ok += 1,
            // Whoever is looked at once the first one is there is refused by the column's own rule,
            // which comes before the key's.
            Err(DbError::ValueTaken { ref message, .. })
                if [
                    ou_model_hooks::api_key_permission::PERMISSION_ALREADY_ASSIGNED_MESSAGE,
                    "API Key Permission with the same permission already exists.",
                ]
                .contains(&message.as_str()) =>
            {
                akp_refused += 1;
            }
            Err(other) => {
                return Err(format!("unexpected api key permission error: {other:?}").into())
            }
        }
    }
    assert_eq!((akp_ok, akp_refused), (1, 7));
    let akp_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ApiKeyPermission"
           WHERE "apiKeyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&api_key_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(akp_rows, 1);

    Ok(())
}
