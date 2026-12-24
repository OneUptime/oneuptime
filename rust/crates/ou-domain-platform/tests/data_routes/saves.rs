//! What goes with a data check, a reconciliation, a data product and a BI tool is made as the
//! record is saved, by anybody and with their permissions: a check's monitor, a reconciliation's
//! two checks and its monitor, a data product's monitor and its SLO, the monitor on a Power BI
//! tool's failed refreshes. Saved here as an API key of the project saves, through the service the
//! API, the MCP server and the workflows write by.

use crate::common::{api_key_headers, TestResult};
use crate::support::Platform;
use ou_cache::LocalCacheBackend;
use ou_db_pg::left_undone::heard;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgRow, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::data_observability::set_up_on_save::{
    SetUpSavedRecordsExecutor, SET_UP_SAVED_RECORDS_JOB,
};
use ou_workers::catalog::{core_job_catalog, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The project's statuses and severities, which its monitors start from.
async fn seed(platform: &Platform) -> TestResult {
    let [operational, degraded, offline, severity, alert_severity] =
        [(); 5].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
                                                "isOperationalState", "isOfflineState")
                   VALUES ('{operational}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1, true, false),
                          ('{degraded}', 1, '{{project}}', 'Degraded', 'degraded', '#ffff00', 2, false, false),
                          ('{offline}', 1, '{{project}}', 'Offline', 'offline', '#ff0000', 3, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{alert_severity}', 1, '{{project}}', 'High', 'high', '#ff0000', 1)"##
            ),
        ])
        .await
}

/// A table of a database of the project, with an `amount` column.
async fn table(platform: &Platform, name: &str) -> TestResult<Uuid> {
    let (store, asset) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', '{name}', 'manual:{store}', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName",
                                            "name", "columns")
                   VALUES ('{asset}', 1, '{{project}}', '{store}', 'public.{name}', 'public', '{name}',
                           '[{{"name": "id", "type": "uuid"}}, {{"name": "amount", "type": "numeric"}}]')"#
            ),
        ])
        .await?;
    Ok(asset)
}

/// An API key of the project that holds `permission`.
fn key(platform: &Platform, permission: &str) -> InteractionProps {
    let mut props = InteractionProps::for_api_key(
        platform.project,
        Uuid::new_v4().to_string(),
        Some("Terraform"),
    );
    props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// [`key`], which may read, change and delete no monitor but those with `label`.
fn key_for_monitors_with(platform: &Platform, permission: &str, label: Uuid) -> InteractionProps {
    let mut props = key(platform, permission);
    for held in props.user_tenant_access_permission.values_mut() {
        for permission in [
            "ReadProjectMonitor",
            "EditProjectMonitor",
            "DeleteProjectMonitor",
        ] {
            let limited = UserPermission::allow(permission).with_labels([label.to_string()]);
            held.permissions.push(limited);
        }
    }
    props
}

fn row(columns: &Value) -> PgRow {
    columns.as_object().cloned().unwrap_or_default()
}

/// Creates a record as `props`: it, and what the save left undone.
async fn create(
    platform: &Platform,
    model: &str,
    columns: Value,
    props: &InteractionProps,
) -> TestResult<(PgRow, Vec<String>)> {
    let service = platform.state.hooked_service.clone().ok_or("no service")?;
    let mut columns = row(&columns);
    columns.insert("projectId".to_string(), json!(platform.project));
    let table = find_table(model).ok_or("no such table")?;
    let (created, left_undone) = heard(service.create(table, columns, props, Vec::new())).await;
    Ok((created?.record, left_undone))
}

/// Changes the record `id` as `props`: what the save left undone.
async fn change(
    platform: &Platform,
    model: &str,
    id: Uuid,
    columns: Value,
    props: &InteractionProps,
) -> TestResult<Vec<String>> {
    let service = platform.state.hooked_service.clone().ok_or("no service")?;
    let table = find_table(model).ok_or("no such table")?;
    let (changed, left_undone) =
        heard(service.update_one_by_id(table, id, row(&columns), None, props)).await;
    assert_eq!(changed?, 1);
    Ok(left_undone)
}

fn id_of(record: &PgRow) -> TestResult<Uuid> {
    let id = record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no id")?)?)
}

/// What the record `id` holds of these columns, each as text.
async fn columns_of(
    platform: &Platform,
    model: &str,
    id: Uuid,
    columns: &[&str],
) -> TestResult<Value> {
    let columns: Vec<String> = columns
        .iter()
        .map(|column| format!(r#""{column}"::text AS "{column}""#))
        .collect();
    let columns = columns.join(", ");
    let rows = platform
        .read(&format!(
            r#"SELECT {columns} FROM "{model}" WHERE "_id" = '{id}'"#
        ))
        .await?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

async fn monitors(platform: &Platform) -> TestResult<Vec<String>> {
    let rows = platform
        .read(r#"SELECT "name" FROM "Monitor" WHERE "deletedAt" IS NULL ORDER BY "name""#)
        .await?;
    let name = |row: &Value| row["name"].as_str().unwrap_or_default().to_string();
    Ok(rows.iter().map(name).collect())
}

fn too_many(asset: Uuid) -> Value {
    json!({
        "name": "Too many", "dataAssetId": asset, "checkType": "Row Count", "intervalInMinutes": 60,
        "alertCondition": "Above", "alertThreshold": 10,
    })
}

fn power_bi(name: &str) -> Value {
    json!({ "name": name, "tool": "Power BI", "alertOnFailedRefreshes": true })
}

#[tokio::test]
async fn saving_a_check_makes_changes_and_removes_its_monitor() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let terraform = key(&platform, "ProjectMember");

    let (check, left_undone) = create(&platform, "DataCheck", too_many(orders), &terraform).await?;
    assert_eq!(left_undone, Vec::<String>::new());
    let id = id_of(&check)?;
    let monitor = check["monitorId"].as_str().ok_or("no monitor")?.to_string();
    // Whoever saves it is answered with the monitor, and the check keeps it.
    assert_eq!(
        columns_of(&platform, "DataCheck", id, &["monitorId"]).await?,
        json!({ "monitorId": monitor })
    );
    assert!(platform
        .steps_of(&monitor)
        .await?
        .to_string()
        .contains("oneuptime.data.check.value"));

    let changed = change(
        &platform,
        "DataCheck",
        id,
        json!({ "alertThreshold": 25 }),
        &terraform,
    );
    assert_eq!(changed.await?, Vec::<String>::new());
    assert_eq!(
        columns_of(&platform, "DataCheck", id, &["monitorId"]).await?,
        json!({ "monitorId": monitor })
    );
    let steps = platform.steps_of(&monitor).await?;
    let threshold = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/filters/0/value";
    let threshold = steps.pointer(threshold).cloned().unwrap_or_default();
    assert_eq!(threshold.to_string().trim_matches('"'), "25", "{steps}");

    change(
        &platform,
        "DataCheck",
        id,
        json!({ "alertCondition": null, "alertThreshold": null }),
        &terraform,
    )
    .await?;
    assert_eq!(
        columns_of(&platform, "DataCheck", id, &["monitorId"]).await?,
        json!({ "monitorId": null })
    );
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_check_saved_without_its_monitor_gets_it_at_its_next_save() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let [saved, silent] = [(); 2].map(|()| Uuid::new_v4());
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name", "checkType",
                                        "intervalInMinutes", "alertCondition", "alertThreshold")
               VALUES ('{saved}', 1, '{{project}}', '{orders}', 'Saved before', 'Row Count', 60, 'Above', 10),
                      ('{silent}', 1, '{{project}}', '{orders}', 'Tells nobody', 'Row Count', 60, NULL, NULL)"#
        )])
        .await?;
    // OneUptime's own writes, such as a run's result, page nobody anew.
    let root = InteractionProps::root();
    let described = json!({ "description": "Agreed with finance." });
    change(&platform, "DataCheck", saved, described.clone(), &root).await?;
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());

    let terraform = key(&platform, "ProjectMember");
    for check in [saved, silent] {
        let left_undone = change(&platform, "DataCheck", check, described.clone(), &terraform);
        assert_eq!(left_undone.await?, Vec::<String>::new());
    }
    assert_eq!(monitors(&platform).await?.len(), 1);
    let columns = columns_of(&platform, "DataCheck", saved, &["monitorId"]).await?;
    assert_ne!(columns, json!({ "monitorId": null }));
    Ok(())
}

#[tokio::test]
async fn whoever_may_not_make_monitors_hears_that_nobody_is_told() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let archive = table(&platform, "archive").await?;
    let checks_only = key(&platform, "DataObservabilityAdmin");
    for (model, monitor, columns, said) in [
        (
            "DataCheck",
            "monitorId",
            too_many(orders),
            "The check \"Too many\" is saved, but nobody is told when it goes wrong, as its monitor could not be made. ",
        ),
        (
            "DataReconciliation",
            "monitorId",
            json!({
                "name": "Orders match", "toleranceType": "Percent", "tolerance": 1, "intervalInMinutes": 60,
                "sourceDataAssetId": orders, "sourceMeasure": "Row Count",
                "targetDataAssetId": archive, "targetMeasure": "Row Count",
            }),
            "The reconciliation \"Orders match\" is saved, but nobody is told when it goes wrong, as its two checks and its monitor could not be made. ",
        ),
        (
            "DataProduct",
            "monitorId",
            json!({ "name": "Revenue", "slaTargetPercentage": 99, "maxDataAgeInMinutes": 60 }),
            "The data product \"Revenue\" is saved, but nobody is told when it goes wrong, as its monitor and its SLO could not be made. ",
        ),
        (
            "DataBiConnection",
            "refreshMonitorId",
            power_bi("Finance"),
            "The BI tool \"Finance\" is saved, but nobody is told of its failed refreshes, as its monitor could not be made. ",
        ),
    ] {
        let (record, left_undone) = create(&platform, model, columns, &checks_only).await?;
        let [sentence] = left_undone.as_slice() else {
            return Err(format!("{model}: {left_undone:?}").into());
        };
        let why = sentence.strip_prefix(said).ok_or_else(|| sentence.clone())?;
        assert!(why.to_lowercase().contains("permission"), "{why}");
        assert_eq!(
            columns_of(&platform, model, id_of(&record)?, &[monitor, "name"]).await?[monitor],
            Value::Null
        );
    }
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_monitor_that_the_saver_may_not_touch_stays_with_its_record() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let owner = key(&platform, "ProjectAdmin");
    let limited = key_for_monitors_with(&platform, "DataObservabilityAdmin", Uuid::new_v4());
    for (model, noun, monitor, columns, no_alert) in [
        (
            "DataCheck",
            "check",
            "monitorId",
            too_many(orders),
            json!({ "alertCondition": null, "alertThreshold": null }),
        ),
        (
            "DataBiConnection",
            "BI tool",
            "refreshMonitorId",
            power_bi("Finance"),
            json!({ "alertOnFailedRefreshes": false }),
        ),
    ] {
        let (record, _) = create(&platform, model, columns, &owner).await?;
        let id = id_of(&record)?;
        let kept = json!({ monitor: record[monitor] });
        assert!(kept[monitor].is_string(), "{model}: {record:?}");
        let made = monitors(&platform).await?;
        for (columns, may_not) in [
            (json!({ "name": "Renamed" }), "change"),
            (no_alert, "delete"),
        ] {
            let said = format!("The {noun} \"Renamed\" is saved, but its monitor could not follow it. You do not have permission to {may_not} its monitor. The monitor was left as it is.");
            assert_eq!(
                change(&platform, model, id, columns, &limited).await?,
                [said]
            );
            // The next save finds it again, and none is made beside it.
            assert_eq!(columns_of(&platform, model, id, &[monitor]).await?, kept);
            assert_eq!(monitors(&platform).await?, made);
        }
    }
    Ok(())
}

#[tokio::test]
async fn saving_a_power_bi_tool_makes_renames_and_removes_its_monitor() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let terraform = key(&platform, "ProjectAdmin");
    let model = "DataBiConnection";

    let (tool, left_undone) = create(&platform, model, power_bi("Finance"), &terraform).await?;
    assert_eq!(left_undone, Vec::<String>::new());
    let id = id_of(&tool)?;
    let monitor = tool["refreshMonitorId"].as_str().ok_or("no monitor")?;
    // Whoever saves it is answered with the monitor, and the tool keeps it.
    let kept = json!({ "refreshMonitorId": monitor });
    assert_eq!(
        columns_of(&platform, model, id, &["refreshMonitorId"]).await?,
        kept
    );
    assert_eq!(monitors(&platform).await?, ["Finance - Failed Refreshes"]);
    let steps = platform.steps_of(monitor).await?.to_string();
    for part in [
        "oneuptime.data.bi.refresh_failed",
        "[Data] Power BI Refresh Failed - Finance",
    ] {
        assert!(steps.contains(part), "{steps}");
    }
    // The Dashboard asks for it once more after a save: it is the same one.
    let caller = api_key_headers(platform.project);
    let path = format!("/bi-connections/{id}/refresh-alert");
    assert_eq!(
        platform.ask(&caller, &path, json!({})).await?,
        json!({ "monitorId": monitor })
    );

    // Renamed: the monitor's name and its texts follow, and what people chose in it stays.
    let policy = platform.choose_in_monitor(monitor).await?;
    let renamed = json!({ "name": "Sales" });
    assert_eq!(
        change(&platform, model, id, renamed, &terraform).await?,
        Vec::<String>::new()
    );
    assert_eq!(monitors(&platform).await?, ["Sales - Failed Refreshes"]);
    let made = platform.chosen_in_monitor(monitor, policy).await?;
    let says = made["alerts"][0]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(says.starts_with("The last refresh of a dataset of Sales failed"));

    // Turned off and on again.
    let alert = |is_on: bool| json!({ "alertOnFailedRefreshes": is_on });
    assert_eq!(
        change(&platform, model, id, alert(false), &terraform).await?,
        Vec::<String>::new()
    );
    assert_eq!(
        columns_of(&platform, model, id, &["refreshMonitorId"]).await?,
        json!({ "refreshMonitorId": null })
    );
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());
    assert_eq!(
        change(&platform, model, id, alert(true), &terraform).await?,
        Vec::<String>::new()
    );
    assert_eq!(monitors(&platform).await?, ["Sales - Failed Refreshes"]);
    Ok(())
}

#[tokio::test]
async fn only_a_power_bi_tool_that_alerts_gets_a_monitor_and_one_saved_before_at_its_next_save(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let terraform = key(&platform, "ProjectAdmin");
    let model = "DataBiConnection";
    for (tool, alerts) in [("Metabase", true), ("Power BI", false)] {
        let columns = json!({
            "name": tool, "tool": tool, "baseUrl": "https://bi.example.com",
            "alertOnFailedRefreshes": alerts,
        });
        let (record, left_undone) = create(&platform, model, columns, &terraform).await?;
        assert_eq!(left_undone, Vec::<String>::new());
        let renamed = json!({ "name": format!("{tool} of finance") });
        let left_undone = change(&platform, model, id_of(&record)?, renamed, &terraform).await?;
        assert_eq!(left_undone, Vec::<String>::new());
    }
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());

    let saved = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool",
                                               "alertOnFailedRefreshes")
               VALUES ('{saved}', 1, '{{project}}', 'Saved before', 'Power BI', true)"#
        )])
        .await?;
    // OneUptime's own writes, such as what a read found, make none.
    let root = InteractionProps::root();
    change(
        &platform,
        model,
        saved,
        json!({ "dashboardCount": 3 }),
        &root,
    )
    .await?;
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());
    let enabled = json!({ "isEnabled": true });
    let left_undone = change(&platform, model, saved, enabled, &terraform).await?;
    assert_eq!(left_undone, Vec::<String>::new());
    assert_eq!(
        monitors(&platform).await?,
        ["Saved before - Failed Refreshes"]
    );
    Ok(())
}

#[tokio::test]
async fn saving_a_reconciliation_makes_its_checks_and_monitor_and_keeps_them_in_step() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let archive = table(&platform, "archive").await?;
    let terraform = key(&platform, "ProjectMember");
    let made = ["sourceDataCheckId", "targetDataCheckId", "monitorId"];
    let (reconciliation, left_undone) = create(
        &platform,
        "DataReconciliation",
        json!({
            "name": "Orders match", "toleranceType": "Percent", "tolerance": 1, "intervalInMinutes": 60,
            "sourceDataAssetId": orders, "sourceMeasure": "Row Count",
            "targetDataAssetId": archive, "targetMeasure": "Row Count",
        }),
        &terraform,
    )
    .await?;
    assert_eq!(left_undone, Vec::<String>::new());
    let id = id_of(&reconciliation)?;
    let before = columns_of(&platform, "DataReconciliation", id, &made).await?;
    for column in made {
        assert_eq!(reconciliation[column], before[column], "{column}");
        assert!(before[column].is_string(), "{column}: {before}");
    }
    // Its two checks tell nobody themselves, so there is one monitor.
    assert_eq!(monitors(&platform).await?.len(), 1);

    let changes = json!({
        "targetMeasure": "Sum", "targetColumnName": "amount", "intervalInMinutes": 15, "tolerance": 2,
    });
    let left_undone = change(&platform, "DataReconciliation", id, changes, &terraform).await?;
    assert_eq!(left_undone, Vec::<String>::new());
    let after = columns_of(&platform, "DataReconciliation", id, &made).await?;
    assert_eq!(after["monitorId"], before["monitorId"]);
    let target = after["targetDataCheckId"].as_str().ok_or("no target")?;
    assert_eq!(
        columns_of(
            &platform,
            "DataCheck",
            Uuid::parse_str(target)?,
            &["checkType", "columnName", "intervalInMinutes"]
        )
        .await?,
        json!({ "checkType": "Sum", "columnName": "amount", "intervalInMinutes": "15" })
    );
    Ok(())
}

#[tokio::test]
async fn saving_a_data_product_makes_its_monitor_and_its_slo() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let made = ["monitorId", "serviceLevelObjectiveId"];

    // Who may make monitors and no SLOs gets the monitor, and hears about the SLO.
    let (product, left_undone) = create(
        &platform,
        "DataProduct",
        json!({ "name": "Revenue", "slaTargetPercentage": 99, "maxDataAgeInMinutes": 60 }),
        &key(&platform, "ProjectMember"),
    )
    .await?;
    let [sentence] = left_undone.as_slice() else {
        return Err(format!("{left_undone:?}").into());
    };
    assert!(
        sentence.starts_with(
            "The data product \"Revenue\" is saved and its monitor watches it, but its SLO could not be made. You do not have permission"
        ),
        "{sentence}"
    );
    let id = id_of(&product)?;
    let before = columns_of(&platform, "DataProduct", id, &made).await?;
    assert!(before["monitorId"].is_string(), "{before}");
    assert_eq!(before["serviceLevelObjectiveId"], Value::Null);

    // The next save by somebody who may makes the SLO, and keeps the monitor.
    let left_undone = change(
        &platform,
        "DataProduct",
        id,
        json!({ "slaTargetPercentage": 95 }),
        &key(&platform, "ProjectAdmin"),
    )
    .await?;
    assert_eq!(left_undone, Vec::<String>::new());
    let after = columns_of(&platform, "DataProduct", id, &made).await?;
    assert_eq!(after["monitorId"], before["monitorId"]);
    let slo = after["serviceLevelObjectiveId"].as_str().ok_or("no SLO")?;
    let target = columns_of(
        &platform,
        "ServiceLevelObjective",
        Uuid::parse_str(slo)?,
        &["targetPercentage"],
    )
    .await?;
    let target: f64 = target["targetPercentage"]
        .as_str()
        .unwrap_or_default()
        .parse()?;
    assert!((target - 95.0).abs() < f64::EPSILON, "{target}");
    Ok(())
}

#[tokio::test]
async fn the_requests_that_set_a_record_up_can_be_sent_with_an_api_key() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let [check, reconciliation, product, tool] = [(); 4].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name", "checkType",
                                            "intervalInMinutes", "alertCondition", "alertThreshold")
                   VALUES ('{check}', 1, '{{project}}', '{orders}', 'Saved before', 'Row Count', 60, 'Above', 10)"#
            ),
            &format!(
                r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "intervalInMinutes",
                                                     "toleranceType", "tolerance", "sourceDataAssetId",
                                                     "sourceMeasure", "targetDataAssetId", "targetMeasure")
                   VALUES ('{reconciliation}', 1, '{{project}}', 'Orders match', 60, 'Percent', 1,
                           '{orders}', 'Row Count', '{orders}', 'Row Count')"#
            ),
            &format!(
                r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "slaTargetPercentage")
                   VALUES ('{product}', 1, '{{project}}', 'Revenue', 99)"#
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool",
                                                   "alertOnFailedRefreshes")
                   VALUES ('{tool}', 1, '{{project}}', 'Finance', 'Power BI', true)"#
            ),
        ])
        .await?;
    let key = api_key_headers(platform.project);
    for path in [
        format!("/checks/{check}/alert"),
        format!("/reconciliations/{reconciliation}/sync"),
        format!("/data-products/{product}/sync"),
        format!("/bi-connections/{tool}/refresh-alert"),
    ] {
        // Two at once, as when a page asks right after a save: they make one monitor.
        let (made, asked_too) = tokio::join!(
            platform.ask(&key, &path, json!({})),
            platform.ask(&key, &path, json!({}))
        );
        let (made, asked_too) = (made?, asked_too?);
        assert!(made["monitorId"].is_string(), "{path}: {made}");
        assert_eq!(made["monitorId"], asked_too["monitorId"], "{path}");
    }
    assert_eq!(monitors(&platform).await?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_write_of_many_checks_sets_up_the_first_and_a_job_the_others() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataAssetId", "name", "checkType",
                                        "intervalInMinutes", "alertCondition", "alertThreshold")
               SELECT 1, '{{project}}', '{orders}', 'Check ' || n, 'Row Count', 60, 'Above', 10
               FROM generate_series(1, 28) AS n"#
        )])
        .await?;
    let service = platform.state.hooked_service.clone().ok_or("no service")?;
    let mut every = UpdateBy::new(
        Map::from_iter([("projectId".to_string(), json!(platform.project))]),
        row(&json!({ "alertThreshold": 12 })),
        key(&platform, "ProjectMember"),
    );
    every.limit = 100;
    let checks = find_table("DataCheck").ok_or("DataCheck")?;
    let (changed, left_undone) = heard(service.update_by(checks, every)).await;
    assert_eq!(changed?, 28);
    assert_eq!(
        left_undone,
        ["3 more of the saved checks are being set up now: that takes some minutes, and the page of each says what became of it."]
    );
    assert_eq!(monitors(&platform).await?.len(), 25);

    let jobs = platform.take_jobs(SET_UP_SAVED_RECORDS_JOB).await?;
    let [job] = jobs.as_slice() else {
        return Err(format!("{} jobs", jobs.len()).into());
    };
    let executor = SetUpSavedRecordsExecutor::new(ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(500)),
    ));
    let spec = core_job_catalog()
        .iter()
        .find(|spec| spec.name == SET_UP_SAVED_RECORDS_JOB)
        .ok_or("the job is not in the catalog")?;
    let context = WorkerJobContext::new(
        spec.name,
        spec.queue,
        json!({ "jobName": spec.name, "data": job }),
        JobDeadline::none(),
    );
    let run = executor.execute(spec, &context).await?;
    assert_eq!(run.summary, "Set up 3 of 3 saved checks, 0 left");
    assert_eq!(monitors(&platform).await?.len(), 28);
    Ok(())
}

#[tokio::test]
async fn a_file_of_checks_applied_again_sets_up_what_it_could_not() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    table(&platform, "orders").await?;
    let file = json!({
        "manifest": "checks:\n  - name: Too many\n    table: public.orders\n    type: Row Count\n    alert: { when: Above, threshold: 10 }\n",
    });
    let checks_only = platform.member("DataObservabilityAdmin").await?;
    let applied = platform
        .ask(&checks_only, "/checks/apply", file.clone())
        .await?;
    assert_eq!(
        applied["created"],
        json!(["public.orders: Too many"]),
        "{applied}"
    );
    let warnings = applied["warnings"].as_array().ok_or("no warnings")?;
    assert_eq!(warnings.len(), 1, "{applied}");
    assert!(
        warnings[0].as_str().is_some_and(
            |told| told.starts_with("Too many: saved, but its alert could not be set up: ")
        ),
        "{applied}"
    );
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());

    let member = platform.member("ProjectMember").await?;
    let applied = platform.ask(&member, "/checks/apply", file).await?;
    assert_eq!(
        applied["unchanged"],
        json!(["public.orders: Too many"]),
        "{applied}"
    );
    assert_eq!(applied["warnings"], json!([]), "{applied}");
    assert_eq!(monitors(&platform).await?.len(), 1);
    Ok(())
}

/// The error of a save that is refused is its own; nothing is told beside it.
#[tokio::test]
async fn a_check_that_is_refused_sets_nothing_up() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let service = platform.state.hooked_service.clone().ok_or("no service")?;
    let mut columns = row(&too_many(orders));
    columns.insert("projectId".to_string(), json!(platform.project));
    let checks = find_table("DataCheck").ok_or("DataCheck")?;
    let viewer = key(&platform, "DataObservabilityViewer");
    let (refused, left_undone) = heard(service.create(checks, columns, &viewer, Vec::new())).await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );
    assert_eq!(left_undone, Vec::<String>::new());
    assert_eq!(monitors(&platform).await?, Vec::<String>::new());
    Ok(())
}
