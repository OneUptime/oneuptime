//! With which login a network device is asked for its monitor.

use ou_db_pg::testing::fresh_pool;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::hydrate_network_device_monitors;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Writes a record of `project` with these columns, and returns its id.
async fn insert(pool: &PgPool, table: &str, project: Uuid, mut record: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    record["_id"] = json!(id);
    record["projectId"] = json!(project);
    record["version"] = json!(1);
    let columns = record.as_object().ok_or("no record")?.keys();
    let columns: Vec<String> = columns.map(|column| format!(r#""{column}""#)).collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    let insert = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(record);
    insert.execute(pool).await?;
    Ok(id)
}

/// Issue #17588: a device without a login of its own is asked with that of its own site. The login
/// of a region is not sent to the devices of a unit below it.
#[tokio::test]
async fn a_device_is_asked_with_the_login_of_its_own_site_and_of_none_above_it() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Acme', 'acme')
           RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    let mut logins = Vec::new();
    for community in ["of the region", "of the device"] {
        let login =
            json!({ "name": community, "snmpVersion": "V2c", "snmpCommunityString": community });
        logins.push(insert(&pool, "NetworkSnmpCredentialProfile", project, login).await?);
    }
    let site = |name: &str, parent: Option<Uuid>, login: Option<Uuid>| {
        json!({ "name": name, "slug": name, "parentSiteId": parent,
                "snmpCredentialProfileId": login, "nextRollupDueAt": "2026-12-24T12:00:00Z" })
    };
    let region = site("Region", None, Some(logins[0]));
    let region = insert(&pool, "NetworkSite", project, region).await?;
    let unit = site("Unit", Some(region), None);
    let unit = insert(&pool, "NetworkSite", project, unit).await?;

    for (site, login, community) in [
        (region, None, json!("of the region")),
        (unit, None, Value::Null),
        (unit, Some(logins[1]), json!("of the device")),
        (region, Some(logins[1]), json!("of the device")),
    ] {
        let device = json!({ "name": "Switch", "slug": Uuid::new_v4(), "hostname": "10.60.0.1",
                             "siteId": site, "snmpCredentialProfileId": login });
        let device = insert(&pool, "NetworkDevice", project, device).await?;
        let step = json!({ "id": "step", "networkDeviceMonitor": { "networkDeviceId": device } });
        let steps = json!([{ "_type": "MonitorStep", "value": step }]);
        let mut monitors = [json!({
            "projectId": project,
            "monitorType": "Network Device",
            "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } },
        })];
        let secrets = KeySecrets::new("test-secret", None);
        hydrate_network_device_monitors(&pool, &secrets, &mut monitors).await?;
        let asked = "/monitorSteps/value/monitorStepsInstanceArray/0/value/snmpMonitor";
        let asked = monitors[0]
            .pointer(asked)
            .ok_or("the step names no address")?;
        assert_eq!(asked["hostname"], "10.60.0.1");
        assert_eq!(asked["communityString"], community, "{asked}");
    }
    Ok(())
}
