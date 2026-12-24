//! Linking a network device to the Meraki appliance it is, over the routes, PostgreSQL and
//! ClickHouse, as Node's `NetworkControllerApplianceLink.test.ts` has it: what a person is
//! offered, what they may link, and where the traffic stored for the appliance goes.

use super::network_pages_pg::{ask, nobody_yet, sign_in_holding, TestResult, PROJECT};
use axum::Router;
use chrono::{Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PermissionScope, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
    UserPermission,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::{or_skip, TestClickHouseDatabase, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// The appliance at Leeds, which is no device here yet.
const LEEDS: &str = "Q2PN-LDS0-0012";
/// The appliance at York, which York's router is by its serial number.
const YORK: &str = "Q2PN-YRK0-0007";
/// One that went silent ten days ago.
const HULL: &str = "Q2PN-HUL0-0099";
const LIST: &str = "/network-traffic/usage-appliances";
const LINK: &str = "/network-traffic/link-appliance";
const UNLINK: &str = "/network-traffic/unlink-appliance";
const NOT_FOUND: &str = "Network device not found";

/// A project with a Meraki organization, and a router at Leeds and one at York.
struct Branches {
    _databases: (TestPgDatabase, TestClickHouseDatabase),
    pool: PgPool,
    traffic: Arc<ClickHouseClient>,
    people: Arc<InMemoryAuthResolver>,
    told: Arc<RecordingAuditEmitter>,
    app: Router,
    leeds: Uuid,
    york: Uuid,
    /// The label each router alone carries.
    leeds_label: Uuid,
    york_label: Uuid,
}

async fn label(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r##"INSERT INTO "Label" ("projectId", "name", "slug", "color", "version")
            VALUES ($1::uuid, $2, $2 || gen_random_uuid(), '#3b82f6', 1) RETURNING "_id""##,
    )
    .bind(PROJECT)
    .bind(name)
    .fetch_one(pool)
    .await?)
}

async fn router_at(
    pool: &PgPool,
    (name, hostname): (&str, &str),
    serial: Option<&str>,
    label: Uuid,
) -> TestResult<Uuid> {
    let device: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "serialNumber",
             "version")
           VALUES ($1::uuid, $2, gen_random_uuid()::text, $3, $4, 1) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(name)
    .bind(hostname)
    .bind(serial)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(device)
    .bind(label)
    .execute(pool)
    .await?;
    Ok(device)
}

/// `None` to skip: without the test databases.
async fn branches() -> TestResult<Option<Branches>> {
    let Some((pg, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch, client)) = fresh_clickhouse_tables(&["NetworkTrafficUsageV1"]).await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1::uuid, 'Acme', 'acme', 1)"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let connection: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkControllerConnection" ("projectId", "name", "provider", "secrets",
             "version")
           VALUES ($1::uuid, 'Acme Networks', 'meraki', '{}', 1) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    let leeds_label = label(&pool, "leeds").await?;
    let york_label = label(&pool, "york").await?;
    let leeds = router_at(
        &pool,
        ("BR012-EDGE-GW01", "203.0.113.12"),
        None,
        leeds_label,
    )
    .await?;
    let york = router_at(
        &pool,
        ("York edge router", "203.0.113.7"),
        Some(YORK),
        york_label,
    )
    .await?;

    let told = Arc::new(RecordingAuditEmitter::default());
    let people = nobody_yet();
    let traffic = Arc::new(client);
    let config = CoreDomainConfig::default();
    let app = server(&pool, &people, &told, Some(&traffic), config);
    let branches = Branches {
        _databases: (pg, ch),
        pool,
        traffic,
        people,
        told,
        app,
        leeds,
        york,
        leeds_label,
        york_label,
    };
    let (nobody, york) = (Uuid::parse_str(PROJECT)?, branches.york);
    for (kind, serial, name, network, holder, hours_ago) in [
        ("uplink", LEEDS, "LDS MX68", "L_12", nobody, 2),
        ("uplinkHealth", LEEDS, "LDS MX68", "L_12", nobody, 2),
        ("application", "", "", "L_12", nobody, 2),
        ("client", "", "", "L_12", nobody, 2),
        ("uplink", YORK, "YRK MX68", "L_7", york, 3),
        ("application", "", "", "L_7", york, 3),
        ("uplink", HULL, "HUL MX68", "L_99", nobody, 240),
    ] {
        let network_name = match network {
            "L_12" => "Branch 012 · Leeds",
            "L_7" => "Branch 007 · York",
            _ => "Branch 099 · Hull",
        };
        let ended = Utc::now() - Duration::hours(hours_ago);
        let started = format_clickhouse_datetime64(ended - Duration::hours(1));
        let ended = format_clickhouse_datetime64(ended);
        branches
            .traffic
            .execute(&format!(
                "INSERT INTO NetworkTrafficUsageV1Local (projectId, networkDeviceId, \
                 connectionId, kind, controllerNetworkId, controllerNetworkName, deviceSerial, \
                 deviceName, sentOctets, receivedOctets, windowStartAt, windowEndAt, _id) \
                 VALUES ('{PROJECT}', '{holder}', '{connection}', '{kind}', '{network}', \
                 '{network_name}', '{serial}', '{name}', 1000, 2500, '{started}', '{ended}', \
                 '{}')",
                Uuid::new_v4()
            ))
            .await?;
    }
    Ok(Some(branches))
}

fn server(
    pool: &PgPool,
    people: &Arc<InMemoryAuthResolver>,
    told: &Arc<RecordingAuditEmitter>,
    traffic: Option<&Arc<ClickHouseClient>>,
    config: CoreDomainConfig,
) -> Router {
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let mut state = CoreDomainState::with_in_memory_providers(config, people.clone(), store);
    let audited = PgServiceConfig {
        audit_emitter: Some(told.clone()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    state.records = Some(Arc::new(PgService::new(executor, audited)));
    if let Some(traffic) = traffic {
        state = state.with_clickhouse(Arc::clone(traffic));
    }
    build_router(Arc::new(state))
}

impl Branches {
    /// Signs in somebody new who holds `permissions`.
    fn somebody(&self, permissions: Vec<UserPermission>) -> TestResult<String> {
        sign_in_holding(&self.people, &Uuid::new_v4().to_string(), permissions)
    }

    fn owner(&self) -> TestResult<String> {
        self.somebody(vec![UserPermission::allow("ProjectOwner")])
    }

    /// Somebody who may read the router at Leeds alone, and change it.
    fn leeds_engineer(&self) -> TestResult<String> {
        let label = [self.leeds_label.to_string()];
        self.somebody(
            ["ReadNetworkDevice", "EditNetworkDevice"]
                .map(|name| UserPermission::allow(name).with_labels(label.clone()))
                .to_vec(),
        )
    }

    async fn link(&self, person: &str, device: Uuid, serial: &str) -> TestResult<(u16, Value)> {
        let body = json!({ "networkDeviceId": device, "deviceSerial": serial });
        ask(&self.app, person, LINK, &body).await
    }

    async fn unlink(&self, person: &str, device: Uuid) -> TestResult<(u16, Value)> {
        let body = json!({ "networkDeviceId": device });
        ask(&self.app, person, UNLINK, &body).await
    }

    /// The serial numbers `person` is offered for the router at Leeds, narrowed to `search`, and
    /// the whole answer.
    async fn offered(&self, person: &str, search: &str) -> TestResult<(Vec<String>, Value)> {
        let body = json!({ "networkDeviceId": self.leeds, "search": search });
        let (status, answer) = ask(&self.app, person, LIST, &body).await?;
        assert_eq!(status, 200, "{answer}");
        let listed = answer["appliances"].as_array().ok_or("a list")?;
        let serials = listed.iter().filter_map(|it| it["serial"].as_str());
        Ok((serials.map(str::to_string).collect(), answer))
    }

    /// The serial number on each router: Leeds, York.
    async fn serials(&self) -> TestResult<[Option<String>; 2]> {
        let mut serials = [None, None];
        for (serial, device) in serials.iter_mut().zip([self.leeds, self.york]) {
            *serial = sqlx::query_scalar(
                r#"SELECT "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#,
            )
            .bind(device)
            .fetch_one(&self.pool)
            .await?;
        }
        Ok(serials)
    }

    /// Whom the stored traffic is filed under, by its kind and the appliance or network it is of.
    async fn filed(&self) -> TestResult<BTreeMap<String, &'static str>> {
        let rows: Vec<Value> = self
            .traffic
            .query_json_rows(
                "SELECT DISTINCT concat(kind, ' ', \
                 if(deviceSerial != '', deviceSerial, controllerNetworkId)) AS what, \
                 networkDeviceId AS holder FROM NetworkTrafficUsageV1",
            )
            .await?;
        let (leeds, york) = (self.leeds.to_string(), self.york.to_string());
        let holder = |id: &str| match id {
            PROJECT => "the project",
            id if id == leeds => "Leeds",
            id if id == york => "York",
            _ => "somebody else",
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let what = row["what"].as_str()?.to_string();
                Some((what, holder(row["holder"].as_str()?)))
            })
            .collect())
    }

    /// Waits for the stored traffic to be filed under `leeds` and `york`: ClickHouse changes
    /// what it stores after it has answered.
    async fn filed_under(&self, leeds: &'static str, york: &'static str) -> TestResult {
        let expected = BTreeMap::from([
            (format!("uplink {LEEDS}"), leeds),
            (format!("uplinkHealth {LEEDS}"), leeds),
            ("application L_12".to_string(), leeds),
            ("client L_12".to_string(), leeds),
            (format!("uplink {YORK}"), york),
            ("application L_7".to_string(), york),
            (format!("uplink {HULL}"), "the project"),
        ]);
        let mut filed = self.filed().await?;
        for _ in 0..300 {
            if filed == expected {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(100)).await;
            filed = self.filed().await?;
        }
        assert_eq!(filed, expected);
        Ok(())
    }

    /// The serial numbers the audit log is told of, each as it was and as it is now.
    fn told_of(&self) -> Vec<(String, Value, Value)> {
        let updates = self.told.updates().into_iter();
        updates
            .map(|it| {
                let of = |row: &serde_json::Map<String, Value>| row["serialNumber"].clone();
                (it.event.record_id, of(&it.before), of(&it.after))
            })
            .collect()
    }
}

/// A route's refusal: its status, and what it says.
fn refusal((status, answer): (u16, Value)) -> (u16, String) {
    let message = answer["message"].as_str().unwrap_or_default();
    (status, message.to_string())
}

fn not_reported(serial: &str) -> (u16, String) {
    let message = format!("No Meraki connection of this project reported an appliance with serial number {serial} in the last 7 days.");
    (400, message)
}

#[tokio::test]
async fn a_person_is_offered_the_appliances_whose_traffic_they_may_read() -> TestResult {
    let world = or_skip!(branches().await?);
    let owner = world.owner()?;
    // The likely one first, saying why; one that is a device here says which.
    let (serials, answer) = world.offered(&owner, "").await?;
    assert_eq!(serials, [LEEDS, YORK]);
    assert_eq!(
        (&answer["total"], &answer["matching"]),
        (&json!(2), &json!(2))
    );
    let mut leeds = answer["appliances"][0].clone();
    let last_seen = leeds["lastSeenAt"].take();
    assert!(last_seen.as_str().is_some_and(|at| at.ends_with('Z')));
    assert_eq!(
        leeds,
        json!({
            "serial": LEEDS,
            "name": "LDS MX68",
            "controllerNetworkId": "L_12",
            "controllerNetworkName": "Branch 012 · Leeds",
            "connectionName": "Acme Networks",
            "lastSeenAt": null,
            "octets": 3500,
            "isLikely": true,
            "likenessReason": "number",
            "likenessShared": "12",
        })
    );
    let york = &answer["appliances"][1];
    assert_eq!(york["linkedDeviceId"], world.york.to_string());
    assert_eq!(york["linkedDeviceName"], "York edge router");
    assert_eq!(york["isLikely"], false);
    let (serials, answer) = world.offered(&owner, " YRK ").await?;
    assert_eq!(serials, [YORK]);
    assert_eq!(
        (&answer["total"], &answer["matching"]),
        (&json!(2), &json!(1))
    );

    // Limited to the devices of a label: their appliances alone, and none is this one yet.
    let engineer = world.leeds_engineer()?;
    let nothing = json!({ "appliances": [], "total": 0, "matching": 0 });
    assert_eq!(world.offered(&engineer, "").await?.1, nothing);
    // Limited to the devices they own: those, and what is no device of anybody's.
    let caretaker = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'care@example.com', 'Care', 'care', 1)"#)
        .bind(caretaker)
        .execute(&world.pool)
        .await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceOwnerUser" ("projectId", "networkDeviceId", "userId", "version") VALUES ($1::uuid, $2, $3, 1)"#)
        .bind(PROJECT)
        .bind(world.leeds)
        .bind(caretaker)
        .execute(&world.pool)
        .await?;
    let reads = || UserPermission::allow("ReadNetworkDevice");
    let caretaker = sign_in_holding(
        &world.people,
        &caretaker.to_string(),
        vec![reads().with_scope(PermissionScope::Owned)],
    )?;
    assert_eq!(world.offered(&caretaker, "").await?.0, [LEEDS]);
    // Whom York's devices are kept from.
    let york = [world.york_label.to_string()];
    let block = UserPermission::block("ReadNetworkDevice").with_labels(york.clone());
    let kept_from_york = world.somebody(vec![reads(), block])?;
    let (serials, answer) = world.offered(&kept_from_york, "").await?;
    assert_eq!(
        (serials.as_slice(), &answer["total"]),
        (&[LEEDS.to_string()][..], &json!(1))
    );
    // Of a device somebody may not read, they are told that there is none.
    let of_york = world.somebody(vec![reads().with_labels(york)])?;
    let body = json!({ "networkDeviceId": world.leeds });
    let refused = refusal(ask(&world.app, &of_york, LIST, &body).await?);
    assert_eq!(refused, (404, NOT_FOUND.to_string()));

    // Without a connection there is nothing to link to.
    sqlx::query(r#"UPDATE "NetworkControllerConnection" SET "deletedAt" = now()"#)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.offered(&owner, "").await?.1, nothing);
    Ok(())
}

#[tokio::test]
async fn a_link_writes_the_serial_number_and_files_the_appliances_traffic_under_the_device(
) -> TestResult {
    let world = or_skip!(branches().await?);
    let owner = world.owner()?;
    let linked = world.link(&owner, world.leeds, " q2pn-lds0-0012 ").await?;
    let answer = |is_refiled: bool| json!({ "deviceSerial": LEEDS, "isRefiled": is_refiled });
    assert_eq!(linked, (200, answer(true)));
    let both = [Some(LEEDS.to_string()), Some(YORK.to_string())];
    assert_eq!(world.serials().await?, both);
    // Its uplinks, and its network's applications and clients: the device is the network's
    // appliance.
    world.filed_under("Leeds", "York").await?;
    let told = vec![(world.leeds.to_string(), Value::Null, json!(LEEDS))];
    assert_eq!(world.told_of(), told);

    // Who may read this device alone reads the appliance it is.
    let engineer = world.leeds_engineer()?;
    let (serials, answer_now) = world.offered(&engineer, "").await?;
    assert_eq!(serials, [LEEDS]);
    let appliance = &answer_now["appliances"][0];
    assert_eq!(appliance["linkedDeviceName"], "BR012-EDGE-GW01");
    assert_eq!(appliance["likenessReason"], "serialNumber");

    // Linked again, nothing is written, and nothing is left to file.
    let again = world.link(&owner, world.leeds, LEEDS).await?;
    assert_eq!(again, (200, answer(false)));
    assert_eq!(world.told_of(), told);
    Ok(())
}

#[tokio::test]
async fn an_appliance_is_one_device_and_a_device_one_appliance() -> TestResult {
    let world = or_skip!(branches().await?);
    let (owner, engineer) = (world.owner()?, world.leeds_engineer()?);
    let taken_by = |name: &str| {
        let message = format!("This appliance is linked to {name} already. Unlink it there first.");
        (400, message)
    };
    let link_leeds = |person: String, serial: &'static str| {
        let world = &world;
        async move { TestResult::Ok(refusal(world.link(&person, world.leeds, serial).await?)) }
    };
    // Another device is it by the traffic filed under it.
    let refused = link_leeds(owner.clone(), YORK).await?;
    assert_eq!(refused, taken_by("York edge router"));
    // Neither one that went silent, nor one that is not there, nor one the person does not see.
    let refused = link_leeds(owner.clone(), HULL).await?;
    assert_eq!(refused, not_reported(HULL));
    let refused = link_leeds(owner.clone(), "Q2PN-NONE").await?;
    assert_eq!(refused, not_reported("Q2PN-NONE"));
    for hidden in [LEEDS, YORK] {
        let refused = link_leeds(engineer.clone(), hidden).await?;
        assert_eq!(refused, not_reported(hidden));
    }
    // A device that is another appliance already.
    let refused = refusal(world.link(&owner, world.york, LEEDS).await?);
    let message = format!("This device has the serial number {YORK} already. A device is one appliance: unlink it first.");
    assert_eq!(refused, (400, message));

    // Another device is it by its serial number, or by Meraki's record of it: named to who may
    // read that device.
    world
        .traffic
        .execute(&format!(
            "INSERT INTO NetworkTrafficUsageV1Local SELECT * REPLACE('{}' AS networkDeviceId, \
             windowEndAt + INTERVAL 1 HOUR AS windowEndAt) FROM NetworkTrafficUsageV1Local \
             WHERE deviceSerial = '{LEEDS}'",
            world.leeds
        ))
        .await?;
    let by_meraki =
        json!({ "controller": { "provider": "meraki", "values": { "serialNumber": LEEDS } } });
    for (serial, details) in [(Some(" q2pn-lds0-0012 "), json!({})), (None, by_meraki)] {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "serialNumber" = $2, "discoveredDetails" = $3 WHERE "_id" = $1"#)
            .bind(world.york)
            .bind(serial)
            .bind(details)
            .execute(&world.pool)
            .await?;
        let refused = link_leeds(owner.clone(), LEEDS).await?;
        assert_eq!(refused, taken_by("York edge router"));
        let refused = link_leeds(engineer.clone(), LEEDS).await?;
        assert_eq!(refused, taken_by("another device"));
    }
    assert_eq!(world.serials().await?, [None, None]);
    assert!(world.told_of().is_empty());
    Ok(())
}

#[tokio::test]
async fn who_may_not_change_a_serial_number_neither_links_nor_unlinks() -> TestResult {
    let world = or_skip!(branches().await?);
    // A member changes a device, and not its serial number.
    let member = world.somebody(vec![UserPermission::allow("ProjectMember")])?;
    let not_theirs = "User is not allowed to update on serialNumber column of Network Device. You need one of these permissions: Project Owner, Project Admin, Edit Network Device, Network Admin.";
    // Who reads both routers and changes the one at Leeds has no say in York's.
    let of_leeds = [world.leeds_label.to_string()];
    let engineer = world.somebody(vec![
        UserPermission::allow("ReadNetworkDevice"),
        UserPermission::allow("EditNetworkDevice").with_labels(of_leeds),
    ])?;
    let not_this_one = "You do not have permission to edit this network device.";
    // And who may not read York's is told that there is none.
    let of_leeds_alone = world.leeds_engineer()?;
    for (person, refused) in [
        (member, (400, not_theirs)),
        (engineer, (422, not_this_one)),
        (of_leeds_alone, (404, NOT_FOUND)),
    ] {
        let refused = (refused.0, refused.1.to_string());
        // Told nothing of the appliance either: one that is not there is refused the same way.
        for serial in [YORK, "Q2PN-NONE"] {
            let answer = refusal(world.link(&person, world.york, serial).await?);
            assert_eq!(answer, refused);
        }
        let answer = refusal(world.unlink(&person, world.york).await?);
        assert_eq!(answer, refused);
    }
    // A device of another project is none of this one's.
    let elsewhere: Uuid = sqlx::query_scalar(
        r#"WITH other AS (INSERT INTO "Project" ("name", "slug", "version")
             VALUES ('Other', 'other', 1) RETURNING "_id")
           INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "version")
           SELECT "_id", 'Router', 'router', '203.0.113.9', 1 FROM other RETURNING "_id""#,
    )
    .fetch_one(&world.pool)
    .await?;
    let owner = world.owner()?;
    let answer = refusal(world.link(&owner, elsewhere, LEEDS).await?);
    assert_eq!(answer, (404, NOT_FOUND.to_string()));
    let answer = refusal(world.unlink(&owner, elsewhere).await?);
    assert_eq!(answer, (404, NOT_FOUND.to_string()));

    assert_eq!(world.serials().await?, [None, Some(YORK.to_string())]);
    world.filed_under("the project", "York").await?;
    assert!(world.told_of().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unlink_takes_off_the_devices_own_serial_number_and_nothing_else() -> TestResult {
    let world = or_skip!(branches().await?);
    let owner = world.owner()?;
    // A device without one is linked to none, whatever serial number the request names.
    let body = json!({ "networkDeviceId": world.leeds, "deviceSerial": YORK });
    let refused = refusal(ask(&world.app, &owner, UNLINK, &body).await?);
    let message = "This device is not linked to a Meraki appliance by its serial number.";
    assert_eq!(refused, (400, message.to_string()));
    assert_eq!(world.serials().await?, [None, Some(YORK.to_string())]);

    // Its uplinks and its network's applications go back to the network's page.
    let unlinked = world.unlink(&owner, world.york).await?;
    let answer = json!({ "deviceSerial": YORK, "isRefiled": true });
    assert_eq!(unlinked, (200, answer));
    assert_eq!(world.serials().await?, [None, None]);
    world.filed_under("the project", "the project").await?;
    let told = vec![(world.york.to_string(), json!(YORK), Value::Null)];
    assert_eq!(world.told_of(), told);
    Ok(())
}

/// The connection's next read files what could not be filed now.
#[tokio::test]
async fn a_link_and_its_end_stand_when_the_stored_traffic_cannot_be_filed() -> TestResult {
    let world = or_skip!(branches().await?);
    let owner = world.owner()?;
    let answer = json!({ "deviceSerial": LEEDS, "isRefiled": false });
    // ClickHouse refuses the change: it has no such cluster.
    let elsewhere = CoreDomainConfig {
        clickhouse_cluster: "elsewhere".to_string(),
        ..CoreDomainConfig::default()
    };
    let (pool, people, told) = (&world.pool, &world.people, &world.told);
    let app = server(pool, people, told, Some(&world.traffic), elsewhere);
    let body = json!({ "networkDeviceId": world.leeds, "deviceSerial": LEEDS });
    assert_eq!(ask(&app, &owner, LINK, &body).await?, (200, answer.clone()));
    let both = [Some(LEEDS.to_string()), Some(YORK.to_string())];
    assert_eq!(world.serials().await?, both);
    assert_eq!(
        ask(&app, &owner, UNLINK, &body).await?,
        (200, answer.clone())
    );
    assert_eq!(world.serials().await?, [None, Some(YORK.to_string())]);
    world.filed_under("the project", "York").await?;

    // Without ClickHouse nothing is known of any appliance, and a link still ends.
    let app = server(pool, people, told, None, CoreDomainConfig::default());
    for route in [LIST, LINK] {
        let refused = refusal(ask(&app, &owner, route, &body).await?);
        let message = "Linking a network device to a Meraki appliance needs ClickHouse.";
        assert_eq!(refused, (503, message.to_string()));
    }
    let body = json!({ "networkDeviceId": world.york });
    let unlinked = ask(&app, &owner, UNLINK, &body).await?;
    let answer = json!({ "deviceSerial": YORK, "isRefiled": false });
    assert_eq!(unlinked, (200, answer));
    assert_eq!(world.serials().await?, [None, None]);
    Ok(())
}
