//! `POST /network-traffic/usage-summary` and `/network-traffic/usage-list` on a real ClickHouse
//! and Postgres (#14879): the Meraki side of a Traffic page, from what the project's Meraki
//! connections read, with every field of Node's `NetworkTrafficUsageSummary` and the names the
//! Dashboard's "View all" lists read.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, DurationRound, SecondsFormat, TimeDelta, Utc};
use common::{send_json, TEST_TENANT_ID};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SITE: &str = "51700000-0000-4000-8000-000000000001";
/// A Meraki appliance, its serial number on it.
const MX: &str = "d1000000-0000-4000-8000-000000000001";
/// A router added by hand at its WAN address: no serial number.
const ROUTER: &str = "d1000000-0000-4000-8000-000000000002";
/// A device Meraki says is a switch.
const SWITCH: &str = "d1000000-0000-4000-8000-000000000003";
/// A device linked a moment ago: its traffic is still the project's.
const HQ_MX: &str = "d1000000-0000-4000-8000-000000000004";
const CONNECTION: &str = "c0000000-0000-4000-8000-000000000001";
/// The every key of Node's `NetworkTrafficUsageSummary`, but `deviceAppliance`.
const SUMMARY_KEYS: [&str; 25] = [
    "isAvailable",
    "windowStartAt",
    "windowEndAt",
    "bucketSeconds",
    "totals",
    "primaryKind",
    "applicationTotals",
    "clientTotals",
    "series",
    "topNetworks",
    "topUplinks",
    "uplinkInterfaces",
    "uplinkSeries",
    "topApplications",
    "topDestinations",
    "topClients",
    "topConversations",
    "networkCount",
    "applicationCount",
    "clientCount",
    "lastUplinkAt",
    "lastAnalyticsAt",
    "uplinksReadTo",
    "connections",
    // Never more than these.
    "deviceAppliance",
];

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn grant(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

/// The API, the people of the project who ask it, and the hour the pages are of.
struct Api {
    router: Router,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    _databases: (
        ou_testkit::TestPgDatabase,
        ou_testkit::TestClickHouseDatabase,
    ),
}

impl Api {
    async fn start() -> TestResult<Option<Self>> {
        let Some((pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some((ch, client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
            return Ok(None);
        };
        // An hour that ends on a bucket's edge, so no window is split between two.
        let now = Utc::now();
        let end = now.duration_trunc(TimeDelta::minutes(5))?;
        let start = end - TimeDelta::hours(1);
        seed_inventory(&pool, now, end).await?;
        seed_usage(&client, start).await?;
        let resolver = InMemoryAuthResolver::new(concat!("network-traffic-usage", "-signing"));
        resolver.add_project(ProjectAuthState {
            project_id: TEST_TENANT_ID.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let resolver = Arc::new(resolver);
        let callers = Arc::new(AuthenticatedCallers::new(
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            Arc::new(PgResourceScopeStore::new(pool.clone())),
        ));
        let state = AnalyticsApiState::new(client, callers).with_pg_pool(pool.clone());
        Ok(Some(Self {
            router: analytics_router(Arc::new(state)),
            resolver,
            pool,
            start,
            end,
            _databases: (pg, ch),
        }))
    }

    /// Someone of the project with these permissions.
    fn member(&self, permissions: Vec<UserPermission>) -> TestResult<String> {
        let user_id = Uuid::new_v4().to_string();
        self.resolver.set_user_global_permissions(
            &user_id,
            UserGlobalAccessPermission {
                project_ids: vec![TEST_TENANT_ID.to_string()],
                global_permissions: Vec::new(),
            },
        );
        self.resolver.set_user_tenant_permissions(
            &user_id,
            TEST_TENANT_ID,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        Ok(format!("Bearer {token}"))
    }

    fn owner(&self) -> TestResult<String> {
        self.member(vec![grant("ProjectOwner")])
    }

    async fn ask(&self, path: &str, caller: &str, body: Value) -> TestResult<(StatusCode, Value)> {
        let headers = [("authorization", caller), ("tenantid", TEST_TENANT_ID)];
        let path = format!("/network-traffic/{path}");
        let (status, body) =
            send_json(&self.router, Method::POST, &path, &headers, Some(body)).await?;
        Ok((status, serde_json::from_str(&body).unwrap_or(json!(body))))
    }

    /// The page `extra` names, of the hour.
    fn page(&self, extra: Value) -> Value {
        let mut body = json!({ "startTime": iso(self.start), "endTime": iso(self.end) });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    }

    async fn summary(&self, caller: &str, extra: Value) -> TestResult<Value> {
        let (status, summary) = self.ask("usage-summary", caller, self.page(extra)).await?;
        assert_eq!(status, StatusCode::OK, "{summary}");
        let keys: Vec<&String> = summary
            .as_object()
            .map(|it| it.keys().collect())
            .unwrap_or_default();
        for key in &keys {
            assert!(
                SUMMARY_KEYS.contains(&key.as_str()),
                "{key} is no key of the summary"
            );
        }
        for key in &SUMMARY_KEYS[..24] {
            assert!(
                summary.get(*key).is_some(),
                "the summary has no {key}: {summary}"
            );
        }
        Ok(summary)
    }

    async fn list(&self, caller: &str, extra: Value) -> TestResult<Value> {
        let (status, list) = self.ask("usage-list", caller, self.page(extra)).await?;
        assert_eq!(status, StatusCode::OK, "{list}");
        Ok(list)
    }
}

/// The project's site, devices and Meraki connection.
async fn seed_inventory(pool: &PgPool, now: DateTime<Utc>, end: DateTime<Utc>) -> TestResult {
    let p = TEST_TENANT_ID;
    let switch_details = json!({
        "controller": {
            "provider": "meraki",
            "readBy": { "type": "networkController", "id": CONNECTION, "name": "Meraki HQ" },
            "readAt": iso(now),
            "values": { "name": "Core switch", "productType": "switch", "networkName": "Branch" },
        }
    });
    let read = json!({
        "status": "success",
        "organizationName": "Acme",
        "newestUplinkAt": iso(end - TimeDelta::minutes(1)),
        "warnings": [],
    });
    let pulled = iso(now - TimeDelta::minutes(2));
    let statements = [
        format!(
            r#"INSERT INTO "NetworkSite" (_id, version, "projectId", name, slug) VALUES
               ('{SITE}', 1, '{p}', 'Branch', 'branch')"#
        ),
        format!(
            r#"INSERT INTO "NetworkDevice" (_id, version, "projectId", name, slug, hostname, "serialNumber", "siteId", "discoveredDetails") VALUES
               ('{MX}', 1, '{p}', 'branch-mx', 'branch-mx', '10.1.0.1', 'Q2XX-AAAA-0001', '{SITE}', NULL),
               ('{ROUTER}', 1, '{p}', 'hq-router', 'hq-router', '203.0.113.1', NULL, NULL, NULL),
               ('{SWITCH}', 1, '{p}', 'core-switch', 'core-switch', '10.1.0.2', NULL, NULL, '{switch_details}'::jsonb),
               ('{HQ_MX}', 1, '{p}', 'hq-mx', 'hq-mx', '10.2.0.1', 'q2xx-cccc-0003', NULL, NULL)"#
        ),
        format!(
            r#"INSERT INTO "NetworkControllerConnection" (_id, version, "projectId", name, provider, config, secrets, "isEnabled", "lastPulledAt", "lastSuccessfulPullAt", "lastPullResult") VALUES
               ('{CONNECTION}', 1, '{p}', 'Meraki HQ', 'meraki',
                '{{"region":"global","organizationId":"123","organizationName":"Acme","readIntervalInMinutes":5}}'::jsonb,
                '{{"apiKey":"secret-key-never-shown"}}', true, '{pulled}', '{pulled}', '{read}'::jsonb)"#
        ),
    ];
    // The project and its people are not here: no foreign key is checked.
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for statement in &statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// One row of `NetworkTrafficUsageV1`, its window `from` to `to` minutes past the hour's start.
fn usage(start: DateTime<Utc>, from: i64, to: i64, fields: Value) -> Value {
    let at = |minutes: i64| {
        (start + TimeDelta::minutes(minutes))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": at(to),
        "ingestedAt": at(to),
        "projectId": TEST_TENANT_ID,
        "networkDeviceId": MX,
        "connectionId": CONNECTION,
        "controllerNetworkId": "L_1",
        "controllerNetworkName": "Branch",
        "windowStartAt": at(from),
        "windowEndAt": at(to),
    });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    row
}

/// What the connection read of the hour: the uplinks of two appliances (one of them no device
/// yet), what Meraki measured on them, a network's applications and its clients.
async fn seed_usage(client: &ClickHouseClient, start: DateTime<Utc>) -> TestResult {
    let branch_uplink = |interface: &str, sent: u64, received: u64| json!({ "kind": "uplink", "deviceSerial": "Q2XX-AAAA-0001", "deviceName": "Branch MX", "interfaceName": interface, "sentOctets": sent, "receivedOctets": received });
    let rows = [
        usage(start, 10, 15, branch_uplink("wan1", 1000, 3000)),
        usage(start, 15, 20, branch_uplink("wan1", 2000, 4000)),
        usage(start, 10, 15, branch_uplink("wan2", 100, 200)),
        usage(
            start,
            20,
            25,
            json!({ "kind": "uplink", "networkDeviceId": TEST_TENANT_ID, "controllerNetworkId": "L_2", "controllerNetworkName": "HQ", "deviceSerial": "Q2XX-CCCC-0003", "deviceName": "HQ MX", "interfaceName": "wan1", "sentOctets": 500, "receivedOctets": 500 }),
        ),
        usage(
            start,
            10,
            15,
            json!({ "kind": "uplinkHealth", "deviceSerial": "Q2XX-AAAA-0001", "interfaceName": "wan1", "lossPercent": 0.5, "latencyMs": 20.0 }),
        ),
        // A standby line that carried nothing, and was measured.
        usage(
            start,
            10,
            15,
            json!({ "kind": "uplinkHealth", "deviceSerial": "Q2XX-AAAA-0001", "interfaceName": "wan3", "lossPercent": 0.0, "latencyMs": 15.0 }),
        ),
        // Two hours of it, the first before the range: half counts.
        usage(
            start,
            -60,
            60,
            json!({ "kind": "application", "application": "Microsoft Teams", "destination": "teams.microsoft.com", "protocol": "TCP", "port": 443, "sentOctets": 400, "receivedOctets": 600, "flows": 10, "clients": 3 }),
        ),
        usage(
            start,
            0,
            60,
            json!({ "kind": "application", "application": "YouTube", "destination": "youtube.com", "protocol": "UDP", "port": 443, "sentOctets": 100, "receivedOctets": 900, "flows": 4, "clients": 2 }),
        ),
        // The row that sums a busy window's rest: in the totals, in no list.
        usage(
            start,
            0,
            60,
            json!({ "kind": "application", "sentOctets": 50, "receivedOctets": 50, "flows": 1 }),
        ),
        usage(
            start,
            0,
            60,
            json!({ "kind": "client", "clientKey": "k1", "clientName": "Alice's iPad", "clientIp": "10.0.0.5", "clientMac": "aa:bb:cc:dd:ee:01", "clientManufacturer": "Apple", "sentOctets": 300, "receivedOctets": 700 }),
        ),
        usage(
            start,
            0,
            60,
            json!({ "kind": "client", "clientKey": "k2", "clientName": "Build server", "clientIp": "10.0.0.9", "clientMac": "aa:bb:cc:dd:ee:02", "clientManufacturer": "Dell", "sentOctets": 1000, "receivedOctets": 10 }),
        ),
        usage(
            start,
            0,
            60,
            json!({ "kind": "client", "sentOctets": 5, "receivedOctets": 5 }),
        ),
    ];
    let rows: Vec<String> = rows.iter().map(Value::to_string).collect();
    client
        .insert_json_each_row_bytes(
            "NetworkTrafficUsageV1",
            format!("{}\n", rows.join("\n")).as_bytes(),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_network_s_page_holds_every_field_the_dashboard_reads() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let summary = api.summary(&api.owner()?, json!({})).await?;
    let at = |minutes: i64| iso(api.start + TimeDelta::minutes(minutes));

    assert_eq!(summary["isAvailable"], json!(true));
    assert_eq!(summary["windowStartAt"], json!(iso(api.start)));
    assert_eq!(summary["windowEndAt"], json!(iso(api.end)));
    assert_eq!(summary["bucketSeconds"], json!(300));
    // The uplinks' bytes, and the flows Meraki's traffic analytics counted.
    assert_eq!(summary["primaryKind"], json!("uplink"));
    assert_eq!(
        summary["totals"],
        json!({ "sentOctets": 3600, "receivedOctets": 7700, "flows": 10 })
    );
    assert_eq!(
        summary["applicationTotals"],
        json!({ "sentOctets": 350, "receivedOctets": 1250 })
    );
    assert_eq!(
        summary["clientTotals"],
        json!({ "sentOctets": 1305, "receivedOctets": 715 })
    );
    assert_eq!(
        (
            &summary["networkCount"],
            &summary["applicationCount"],
            &summary["clientCount"]
        ),
        (&json!(2), &json!(2), &json!(2))
    );
    // The chart is the uplinks', never every kind summed.
    assert_eq!(
        summary["series"],
        json!([
            { "time": at(10), "sentOctets": 1100, "receivedOctets": 3200 },
            { "time": at(15), "sentOctets": 2000, "receivedOctets": 4000 },
            { "time": at(20), "sentOctets": 500, "receivedOctets": 500 },
        ])
    );
    assert_eq!(
        summary["topNetworks"],
        json!([
            { "controllerNetworkId": "L_1", "name": "Branch", "sentOctets": 3100, "receivedOctets": 7200 },
            { "controllerNetworkId": "L_2", "name": "HQ", "sentOctets": 500, "receivedOctets": 500 },
        ])
    );
    assert_eq!(
        summary["topUplinks"],
        json!([
            { "deviceSerial": "Q2XX-AAAA-0001", "deviceName": "Branch MX", "controllerNetworkId": "L_1", "controllerNetworkName": "Branch", "interfaceName": "wan1", "sentOctets": 3000, "receivedOctets": 7000, "networkDeviceId": MX },
            { "deviceSerial": "Q2XX-CCCC-0003", "deviceName": "HQ MX", "controllerNetworkId": "L_2", "controllerNetworkName": "HQ", "interfaceName": "wan1", "sentOctets": 500, "receivedOctets": 500 },
            { "deviceSerial": "Q2XX-AAAA-0001", "deviceName": "Branch MX", "controllerNetworkId": "L_1", "controllerNetworkName": "Branch", "interfaceName": "wan2", "sentOctets": 100, "receivedOctets": 200, "networkDeviceId": MX },
        ])
    );
    assert_eq!(
        summary["uplinkInterfaces"],
        json!([
            { "interfaceName": "wan1", "applianceCount": 2, "sentOctets": 3500, "receivedOctets": 7500, "lossPercent": 0.5, "latencyMs": 20.0 },
            { "interfaceName": "wan2", "applianceCount": 1, "sentOctets": 100, "receivedOctets": 200, "lossPercent": null, "latencyMs": null },
            { "interfaceName": "wan3", "applianceCount": 0, "sentOctets": 0, "receivedOctets": 0, "lossPercent": 0.0, "latencyMs": 15.0 },
        ])
    );
    assert_eq!(
        summary["uplinkSeries"],
        json!([
            { "time": at(10), "interfaceName": "wan1", "sentOctets": 1000, "receivedOctets": 3000, "lossPercent": 0.5, "latencyMs": 20.0 },
            { "time": at(10), "interfaceName": "wan2", "sentOctets": 100, "receivedOctets": 200, "lossPercent": null, "latencyMs": null },
            { "time": at(10), "interfaceName": "wan3", "sentOctets": 0, "receivedOctets": 0, "lossPercent": 0.0, "latencyMs": 15.0 },
            { "time": at(15), "interfaceName": "wan1", "sentOctets": 2000, "receivedOctets": 4000, "lossPercent": null, "latencyMs": null },
            { "time": at(20), "interfaceName": "wan1", "sentOctets": 500, "receivedOctets": 500, "lossPercent": null, "latencyMs": null },
        ])
    );
    assert_eq!(
        summary["topApplications"],
        json!([
            { "application": "YouTube", "protocol": "UDP", "port": 443, "sentOctets": 100, "receivedOctets": 900, "flows": 4 },
            { "application": "Microsoft Teams", "protocol": "TCP", "port": 443, "sentOctets": 200, "receivedOctets": 300, "flows": 5 },
        ])
    );
    assert_eq!(
        summary["topDestinations"],
        json!([
            { "destination": "youtube.com", "application": "YouTube", "protocol": "UDP", "port": 443, "sentOctets": 100, "receivedOctets": 900 },
            { "destination": "teams.microsoft.com", "application": "Microsoft Teams", "protocol": "TCP", "port": 443, "sentOctets": 200, "receivedOctets": 300 },
        ])
    );
    assert_eq!(
        summary["topClients"],
        json!([
            { "clientKey": "k2", "name": "Build server", "ip": "10.0.0.9", "mac": "aa:bb:cc:dd:ee:02", "manufacturer": "Dell", "controllerNetworkName": "Branch", "sentOctets": 1000, "receivedOctets": 10 },
            { "clientKey": "k1", "name": "Alice's iPad", "ip": "10.0.0.5", "mac": "aa:bb:cc:dd:ee:01", "manufacturer": "Apple", "controllerNetworkName": "Branch", "sentOctets": 300, "receivedOctets": 700 },
        ])
    );
    assert_eq!(
        summary["topConversations"],
        json!([
            { "controllerNetworkId": "L_1", "controllerNetworkName": "Branch", "destination": "youtube.com", "application": "YouTube", "protocol": "UDP", "port": 443, "sentOctets": 100, "receivedOctets": 900, "flows": 4, "clients": 2 },
            { "controllerNetworkId": "L_1", "controllerNetworkName": "Branch", "destination": "teams.microsoft.com", "application": "Microsoft Teams", "protocol": "TCP", "port": 443, "sentOctets": 200, "receivedOctets": 300, "flows": 5, "clients": 3 },
        ])
    );
    // How fresh the page is, and how far its uplinks were read: past their last traffic, to
    // where the connection's last read got.
    assert_eq!(summary["lastUplinkAt"], json!(at(25)));
    assert_eq!(summary["lastAnalyticsAt"], json!(iso(api.end)));
    assert_eq!(
        summary["uplinksReadTo"],
        json!(iso(api.end - TimeDelta::minutes(1)))
    );
    let connections = &summary["connections"];
    assert_eq!(connections.as_array().map(Vec::len), Some(1));
    assert_eq!(connections[0]["id"], json!(CONNECTION));
    assert_eq!(connections[0]["name"], json!("Meraki HQ"));
    assert_eq!(connections[0]["provider"], json!("meraki"));
    assert_eq!(connections[0]["organizationName"], json!("Acme"));
    assert_eq!(connections[0]["status"], json!("healthy"));
    assert_eq!(connections[0]["readIntervalInMinutes"], json!(5));
    assert!(connections[0]["lastSuccessfulPullAt"].is_string());
    assert!(!summary.to_string().contains("secret-key-never-shown"));
    assert!(summary.get("deviceAppliance").is_none());
    Ok(())
}

#[tokio::test]
async fn an_uplink_filter_narrows_the_totals_but_not_the_uplinks_beside_it() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.owner()?;
    let wan2 = api
        .summary(&owner, json!({ "filters": { "interfaceName": "wan2" } }))
        .await?;
    assert_eq!(
        wan2["totals"],
        json!({ "sentOctets": 100, "receivedOctets": 200, "flows": 10 })
    );
    let compared: Vec<&Value> = wan2["uplinkInterfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|uplink| &uplink["interfaceName"])
        .collect();
    assert_eq!(compared, vec!["wan1", "wan2", "wan3"]);

    let hq = api
        .summary(
            &owner,
            json!({ "filters": { "controllerNetworkId": "L_2" } }),
        )
        .await?;
    assert_eq!(hq["totals"]["sentOctets"], json!(500));
    assert_eq!(hq["topApplications"], json!([]));

    // A filter that is not one is refused, never ignored.
    for (filters, refusal) in [
        (
            json!({ "controllerNetworkId": "L_1' OR 1=1" }),
            "controllerNetworkId is not a network ID",
        ),
        (
            json!({ "deviceSerial": 7 }),
            "deviceSerial is not a serial number",
        ),
        (
            json!({ "interfaceName": "wan1\nwan2" }),
            "interfaceName is not an uplink's name",
        ),
    ] {
        let (status, answer) = api
            .ask(
                "usage-summary",
                &owner,
                api.page(json!({ "filters": filters })),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert!(answer.to_string().contains(refusal), "{answer}");
    }
    let (status, _) = api
        .ask(
            "usage-summary",
            &owner,
            api.page(json!({ "networkDeviceId": MX, "networkSiteId": SITE })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn a_device_s_page_reads_its_own_traffic_and_says_which_appliance_it_is() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.owner()?;

    let mx = api
        .summary(&owner, json!({ "networkDeviceId": MX }))
        .await?;
    assert_eq!(mx["isAvailable"], json!(true));
    assert_eq!(
        mx["totals"],
        json!({ "sentOctets": 3100, "receivedOctets": 7200, "flows": 10 })
    );
    assert_eq!(
        mx["deviceAppliance"],
        json!({ "status": "linked", "serial": "Q2XX-AAAA-0001", "name": "Branch MX", "controllerNetworkName": "Branch", "isLinkedBySerialNumber": true })
    );

    // A site's page reads its devices', and names no appliance.
    let site = api
        .summary(&owner, json!({ "networkSiteId": SITE }))
        .await?;
    assert_eq!(site["totals"], mx["totals"]);
    assert!(site.get("deviceAppliance").is_none());

    // A router added by hand, none of whose traffic is filed: not linked, offered a link.
    let router = api
        .summary(&owner, json!({ "networkDeviceId": ROUTER }))
        .await?;
    assert_eq!(router["isAvailable"], json!(false));
    assert_eq!(router["deviceAppliance"], json!({ "status": "unlinked" }));

    // A device Meraki says is a switch: no Meraki side at all.
    let switch = api
        .summary(&owner, json!({ "networkDeviceId": SWITCH }))
        .await?;
    assert_eq!(switch["isAvailable"], json!(false));
    assert!(switch.get("deviceAppliance").is_none());

    // Linked a moment ago, its traffic still the project's: linked, its traffic to come.
    let linked = api
        .summary(&owner, json!({ "networkDeviceId": HQ_MX }))
        .await?;
    assert_eq!(linked["isAvailable"], json!(false));
    assert_eq!(
        linked["deviceAppliance"],
        json!({ "status": "linked", "serial": "Q2XX-CCCC-0003", "name": "HQ MX", "controllerNetworkName": "HQ", "isLinkedBySerialNumber": true })
    );

    // A device that is not there, or not the caller's to read, is not found.
    let (status, _) = api
        .ask(
            "usage-summary",
            &owner,
            api.page(json!({ "networkDeviceId": "d1000000-0000-4000-8000-0000000000ff" })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn a_page_has_no_meraki_side_without_a_connection_the_caller_may_read() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.owner()?;
    sqlx::query(r#"UPDATE "NetworkControllerConnection" SET "deletedAt" = now()"#)
        .execute(&api.pool)
        .await?;
    let summary = api.summary(&owner, json!({})).await?;
    assert_eq!(summary["isAvailable"], json!(false));
    assert_eq!(summary["connections"], json!([]));
    assert_eq!(summary["totals"]["sentOctets"], json!(0));
    let list = api.list(&owner, json!({ "list": "clients" })).await?;
    assert_eq!(
        list,
        json!({ "list": "clients", "count": 0, "networks": [], "applications": [], "clients": [] })
    );
    Ok(())
}

#[tokio::test]
async fn a_whole_list_is_named_counted_searched_sorted_and_paged() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.owner()?;

    let networks = api.list(&owner, json!({ "list": "networks" })).await?;
    assert_eq!(networks["count"], json!(2));
    assert_eq!(networks["networks"][0]["name"], json!("Branch"));
    assert_eq!(networks["applications"], json!([]));
    let second = api
        .list(&owner, json!({ "list": "networks", "skip": 1, "limit": 1 }))
        .await?;
    assert_eq!(second["count"], json!(2));
    assert_eq!(
        second["networks"],
        json!([{ "controllerNetworkId": "L_2", "name": "HQ", "sentOctets": 500, "receivedOctets": 500 }])
    );

    let tube = api
        .list(&owner, json!({ "list": "applications", "search": "TUBE" }))
        .await?;
    assert_eq!(tube["count"], json!(1));
    assert_eq!(tube["applications"][0]["application"], json!("YouTube"));

    // Every client, by what came in first; a client is found by its MAC address.
    let by_download = api
        .list(&owner, json!({ "list": "clients", "sortBy": "in" }))
        .await?;
    let names: Vec<&Value> = by_download["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|client| &client["name"])
        .collect();
    assert_eq!(names, vec!["Alice's iPad", "Build server"]);
    let found = api
        .list(&owner, json!({ "list": "clients", "search": "ee:02" }))
        .await?;
    assert_eq!(
        found,
        json!({
            "list": "clients",
            "count": 1,
            "networks": [],
            "applications": [],
            "clients": [{ "clientKey": "k2", "name": "Build server", "ip": "10.0.0.9", "mac": "aa:bb:cc:dd:ee:02", "manufacturer": "Dell", "controllerNetworkName": "Branch", "sentOctets": 1000, "receivedOctets": 10 }],
        })
    );

    let (status, answer) = api
        .ask("usage-list", &owner, api.page(json!({ "list": "devices" })))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    Ok(())
}
