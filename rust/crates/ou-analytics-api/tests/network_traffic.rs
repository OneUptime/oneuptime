//! `POST /network-traffic/summary` and `/network-traffic/find-address` on a real ClickHouse and
//! Postgres (#14538): a Traffic page's lists, and what its addresses are called, from the
//! project's Address Names, devices, hosts, cloud resources and Kubernetes nodes and pods, and
//! from the DNS names the flows carried, each only as far as the caller may read it.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use common::{send_json, TEST_TENANT_ID};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    PermissionScope, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "33333333-3333-4000-8000-000000000001";
const SITE: &str = "51700000-0000-4000-8000-000000000001";
const EMPTY_SITE: &str = "51700000-0000-4000-8000-000000000002";
const CORE: &str = "d0000000-0000-4000-8000-000000000001";
const EDGE: &str = "d0000000-0000-4000-8000-000000000002";
const FILE_SERVER: &str = "40570000-0000-4000-8000-000000000001";
const RETIRED: &str = "40570000-0000-4000-8000-000000000002";
const DATABASE: &str = "c1000000-0000-4000-8000-000000000001";
const CLUSTER: &str = "c1570000-0000-4000-8000-000000000001";
const PAYROLL: &str = "ad000000-0000-4000-8000-000000000001";
const OFFICE_LABEL: &str = "1abe1000-0000-4000-8000-000000000001";

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: (!label_ids.is_empty()).then_some(PermissionScope::Labels),
        team_id: None,
        team_name: None,
    }
}

/// The API, and the people of the project who ask it.
struct Api {
    router: Router,
    resolver: Arc<InMemoryAuthResolver>,
    client: ClickHouseClient,
    now: DateTime<Utc>,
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
        let now = Utc::now();
        seed_inventory(&pool, now).await?;
        let resolver = InMemoryAuthResolver::new(concat!("network-traffic", "-signing"));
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
        let state = AnalyticsApiState::new(client.clone(), callers).with_pg_pool(pool);
        Ok(Some(Self {
            router: analytics_router(Arc::new(state)),
            resolver,
            client,
            now,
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

    async fn ask(&self, path: &str, caller: &str, body: Value) -> TestResult<(StatusCode, Value)> {
        let headers = [("authorization", caller), ("tenantid", TEST_TENANT_ID)];
        let path = format!("/network-traffic/{path}");
        let (status, body) =
            send_json(&self.router, Method::POST, &path, &headers, Some(body)).await?;
        Ok((status, serde_json::from_str(&body).unwrap_or(json!(body))))
    }

    /// The summary of the past hour, of the page `body` names.
    async fn summary(&self, caller: &str, body: Value) -> TestResult<Value> {
        let (status, summary) = self.ask("summary", caller, body).await?;
        assert_eq!(status, StatusCode::OK, "{summary}");
        Ok(summary)
    }

    /// What "find an address" answers: each address, its name and where that is from.
    async fn find(&self, caller: &str, query: &str) -> TestResult<Vec<String>> {
        let (status, found) = self
            .ask("find-address", caller, json!({ "query": query }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{found}");
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        Ok(found["matches"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|it| {
                format!(
                    "{} {} {}",
                    text(&it["address"]),
                    text(&it["name"]),
                    text(&it["source"])
                )
            })
            .collect())
    }

    async fn store(&self, flows: &[Flow]) -> TestResult {
        let rows: Vec<String> = flows
            .iter()
            .map(|flow| flow.row(self.now).to_string())
            .collect();
        let rows = format!("{}\n", rows.join("\n"));
        self.client
            .insert_json_each_row_bytes("NetworkFlowV1", rows.as_bytes())
            .await?;
        Ok(())
    }
}

/// The project's inventory, and the names it gives addresses.
async fn seed_inventory(pool: &PgPool, now: DateTime<Utc>) -> TestResult {
    let p = TEST_TENANT_ID;
    let (hour_ago, week_ago, now) = (
        (now - TimeDelta::hours(1)).to_rfc3339(),
        (now - TimeDelta::days(7)).to_rfc3339(),
        now.to_rfc3339(),
    );
    let statements = [
        format!(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES
               ('{OFFICE_LABEL}', 1, '{p}', 'Office', 'office', '#00ff00')"#
        ),
        format!(
            r#"INSERT INTO "NetworkSite" (_id, version, "projectId", name, slug) VALUES
               ('{SITE}', 1, '{p}', 'Mumbai', 'mumbai'),
               ('{EMPTY_SITE}', 1, '{p}', 'Pune', 'pune')"#
        ),
        format!(
            r#"INSERT INTO "NetworkDevice" (_id, version, "projectId", name, slug, hostname, "otherAddresses", "siteId") VALUES
               ('{CORE}', 1, '{p}', 'mumbai-core', 'mumbai-core', '10.0.0.1', '10.0.0.2, 2001:DB8::1', '{SITE}'),
               ('{EDGE}', 1, '{p}', 'edge', 'edge', 'edge.corp.example', NULL, NULL)"#
        ),
        format!(
            r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES
               ('{CORE}', '{OFFICE_LABEL}')"#
        ),
        format!(
            r#"INSERT INTO "NetworkInterface" (_id, version, "projectId", "networkDeviceId", "interfaceIndex", name, alias, "speedInMbps") VALUES
               ('{}', 1, '{p}', '{CORE}', 7, 'Gi0/7', 'uplink', 1000)"#,
            Uuid::new_v4()
        ),
        format!(
            r#"INSERT INTO "NetworkAddressName" (_id, version, "projectId", name, address) VALUES
               ('{PAYROLL}', 1, '{p}', 'Payroll  SaaS', '203.0.113.10'),
               ('{}', 1, '{p}', 'India', '10.18.0.0/16'),
               ('{}', 1, '{p}', 'Mumbai office', '10.18.167.0/24')"#,
            Uuid::new_v4(),
            Uuid::new_v4()
        ),
        format!(
            r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier", "hostIpAddresses", "createdAt", "lastSeenAt") VALUES
               ('{FILE_SERVER}', 1, '{p}', 'fs01', 'fs01', 'fs01.corp', 'fe80::1, 10.18.167.35', '{week_ago}', '{now}'),
               ('{RETIRED}', 1, '{p}', 'old-fs', 'old-fs', 'old-fs.corp', '10.18.167.36', '{week_ago}', '{week_ago}')"#
        ),
        format!(
            r#"INSERT INTO "CloudResource" (_id, version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudEndpoints", "createdAt", "lastSeenAt") VALUES
               ('{DATABASE}', 1, '{p}', 'checkout-db', 'checkout-db', 'arn:aws:rds:checkout', 'database',
                '["checkout.rds.example", "10.9.0.9"]'::jsonb, '{week_ago}', '{now}')"#
        ),
        format!(
            r#"INSERT INTO "KubernetesResource" (_id, version, "projectId", "kubernetesClusterId", kind, name, "namespaceKey", "lastSeenAt", "resourceCreationTimestamp", status) VALUES
               ('{}', 1, '{p}', '{CLUSTER}', 'Pod', 'web-1', 'shop', '{now}', '{hour_ago}', '{{"podIP": "10.42.0.7", "hostIP": "10.0.5.5"}}'::jsonb),
               ('{}', 1, '{p}', '{CLUSTER}', 'Pod', 'log-agent', 'kube-system', '{now}', '{hour_ago}', '{{"podIP": "10.0.5.5", "hostIP": "10.0.5.5"}}'::jsonb),
               ('{}', 1, '{p}', '{CLUSTER}', 'Node', 'node-a', '', '{now}', '{week_ago}',
                '{{"addresses": [{{"type": "Hostname", "address": "10.42.0.7"}}, {{"type": "InternalIP", "address": "10.0.5.5"}}]}}'::jsonb)"#,
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4()
        ),
    ];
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

/// A conversation a device reported.
#[derive(Clone)]
struct Flow {
    project: &'static str,
    /// The device that sent it; the project's ID for an exporter that is no device yet.
    device: &'static str,
    exporter: &'static str,
    source: (&'static str, &'static str),
    destination: (&'static str, &'static str),
    ports: (u16, u16),
    interfaces: (u32, u32),
    protocol: u8,
    octets: u64,
    minutes_ago: i64,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            project: TEST_TENANT_ID,
            device: CORE,
            exporter: "10.0.0.1",
            source: ("10.18.167.35", ""),
            destination: ("203.0.113.10", ""),
            ports: (0, 443),
            interfaces: (3, 7),
            protocol: 6,
            octets: 1_000,
            minutes_ago: 10,
        }
    }
}

impl Flow {
    fn row(&self, now: DateTime<Utc>) -> Value {
        let at = (now - TimeDelta::minutes(self.minutes_ago)).format("%Y-%m-%d %H:%M:%S");
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at.to_string(),
            "projectId": self.project,
            "networkDeviceId": self.device,
            "exporterIp": self.exporter,
            "srcIp": self.source.0,
            "srcName": self.source.1,
            "dstIp": self.destination.0,
            "dstName": self.destination.1,
            "srcPort": self.ports.0,
            "dstPort": self.ports.1,
            "protocol": self.protocol,
            "inputInterfaceIndex": self.interfaces.0,
            "outputInterfaceIndex": self.interfaces.1,
            "octets": self.octets,
            "packets": self.octets / 100,
            "flowCount": 2,
            "samplingRate": 1,
            "flowFormat": "NetFlow v9",
            "flowStartAt": at.to_string(),
            "flowEndAt": at.to_string(),
            "ingestedAt": at.to_string(),
        })
    }
}

/// What a page calls each address: its name, then where that is from, then the subnet.
fn called(summary: &Value) -> Map<String, Value> {
    summary["addressNames"]
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn column(rows: &Value, column: &str) -> Vec<Value> {
    rows.as_array()
        .into_iter()
        .flatten()
        .map(|row| row[column].clone())
        .collect()
}

#[tokio::test]
async fn a_page_calls_its_addresses_by_what_the_project_knows_of_them() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.member(vec![grant("ProjectOwner", &[])])?;
    let flow = Flow::default();
    api.store(&[
        // A host, in a subnet someone named, to an address someone named: both before DNS.
        Flow {
            source: ("10.18.167.35", "fs01.dns.example"),
            destination: ("203.0.113.10", "api.payroll.example"),
            ..flow.clone()
        },
        // A host that was gone before the window names none of its traffic; DNS does, by the
        // newest name.
        Flow {
            source: ("10.18.167.36", "older.dns.example"),
            destination: ("10.0.0.2", ""),
            minutes_ago: 30,
            ..flow.clone()
        },
        Flow {
            source: ("10.0.0.2", ""),
            destination: ("10.18.167.36", "newest.dns.example"),
            minutes_ago: 5,
            ..flow.clone()
        },
        Flow {
            source: ("10.9.0.9", ""),
            destination: ("10.42.0.7", ""),
            ..flow.clone()
        },
        // A node's address is not its pod's that uses its network; an exporter that is no
        // device yet is called by its address's name too.
        Flow {
            device: TEST_TENANT_ID,
            exporter: "2001:db8::1",
            source: ("10.0.5.5", ""),
            destination: ("198.51.100.77", ""),
            ..flow.clone()
        },
    ])
    .await?;

    let summary = api.summary(&owner, json!({})).await?;
    let named = |name: &str, source: &str, id: Option<&str>, subnet: Option<(&str, &str)>| {
        let mut said = json!({ "name": name, "source": source });
        if let Some(id) = id {
            said["resourceId"] = json!(id);
        }
        if let Some((subnet, name)) = subnet {
            said["subnet"] = json!(subnet);
            said["subnetName"] = json!(name);
        }
        said
    };
    let office = Some(("10.18.167.0/24", "Mumbai office"));
    let expected = json!({
        "203.0.113.10": named("Payroll SaaS", "address-name", Some(PAYROLL), None),
        "10.18.167.35": named("fs01", "host", Some(FILE_SERVER), office),
        "10.18.167.36": named("newest.dns.example", "dns", None, office),
        "10.0.0.2": named("mumbai-core", "network-device", Some(CORE), None),
        "2001:db8::1": named("mumbai-core", "network-device", Some(CORE), None),
        "10.9.0.9": named("checkout-db", "cloud-resource", Some(DATABASE), None),
        "10.42.0.7": named("web-1", "kubernetes-pod", None, None),
        "10.0.5.5": named("node-a", "kubernetes-node", None, None),
    });
    // 198.51.100.77 is nobody's: it is shown as itself.
    assert_eq!(Value::Object(called(&summary)), expected);

    // A caller who reads network devices and their flows, and no host, cloud resource or
    // cluster: those records name nothing, and the flows' own names do.
    let network = api.member(vec![grant("NetworkViewer", &[])])?;
    let summary = api.summary(&network, json!({})).await?;
    assert_eq!(
        called(&summary).keys().collect::<Vec<_>>(),
        [
            "10.0.0.2",
            "10.18.167.35",
            "10.18.167.36",
            "2001:db8::1",
            "203.0.113.10"
        ]
    );
    assert_eq!(
        called(&summary)["10.18.167.35"],
        named("fs01.dns.example", "dns", None, office)
    );
    Ok(())
}

#[tokio::test]
async fn a_page_reads_its_own_devices_and_names_what_it_lists() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.member(vec![grant("ProjectOwner", &[])])?;
    let flow = Flow::default();
    api.store(&[
        Flow {
            ports: (443, 52_000),
            octets: 5_000,
            ..flow.clone()
        },
        // ICMP, whose type and code NetFlow v5 writes as ports.
        Flow {
            protocol: 1,
            ports: (0, 2_048),
            octets: 10,
            interfaces: (7, 0),
            ..flow.clone()
        },
        Flow {
            device: EDGE,
            exporter: "10.0.9.9",
            octets: 900,
            ..flow.clone()
        },
        Flow {
            device: TEST_TENANT_ID,
            exporter: "10.0.8.8",
            octets: 300,
            ..flow.clone()
        },
        // Past the window, but the device's newest before today's were this old.
        Flow {
            minutes_ago: 3 * 60,
            ..flow.clone()
        },
        // Another project's, which nobody here reads.
        Flow {
            project: OTHER_PROJECT,
            octets: 1 << 40,
            ..flow.clone()
        },
    ])
    .await?;

    let network = api.summary(&owner, json!({})).await?;
    assert_eq!(
        network["totals"],
        json!({ "octets": 6_210, "packets": 62, "flows": 8 })
    );
    // The service port is the lower one, whichever side it is on; ICMP has none.
    assert_eq!(
        network["topApplications"],
        json!([
            { "protocolNumber": 6, "port": 443, "octets": 6_200, "packets": 62 },
            { "protocolNumber": 1, "port": 0, "octets": 10, "packets": 0 },
        ])
    );
    assert_eq!(
        network["topDevices"],
        json!([
            { "networkDeviceId": CORE, "name": "mumbai-core", "exporterIp": "10.0.0.1", "octets": 5_010, "packets": 50 },
            { "networkDeviceId": EDGE, "name": "edge", "exporterIp": "10.0.9.9", "octets": 900, "packets": 9 },
            // An exporter that is no device yet has neither an ID nor a name.
            { "exporterIp": "10.0.8.8", "octets": 300, "packets": 3 },
        ])
    );
    assert_eq!(network["topInterfaces"], json!([]));
    let mut senders = column(&network["sources"], "exporterIp");
    senders.sort_by_key(ToString::to_string);
    assert_eq!(senders, ["10.0.0.1", "10.0.8.8", "10.0.9.9"]);
    assert_eq!(network["sources"][0]["flowFormat"], "NetFlow v9");
    assert_eq!(network["lastFlowAt"], Value::Null);

    // A device's page: its flows only, its interfaces by name, and when it last sent any.
    let device = api
        .summary(&owner, json!({ "networkDeviceId": CORE }))
        .await?;
    assert_eq!(device["totals"]["octets"], 5_010);
    assert_eq!(device["topDevices"], json!([]));
    assert_eq!(
        device["topInterfaces"],
        json!([
            { "interfaceIndex": 7, "name": "Gi0/7", "alias": "uplink", "speedInMbps": 1000, "inOctets": 10, "outOctets": 5_000 },
            { "interfaceIndex": 3, "inOctets": 5_000, "outOctets": 0 },
        ])
    );
    assert!(device["lastFlowAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));
    let filtered = api
        .summary(
            &owner,
            json!({ "networkDeviceId": CORE, "filters": { "interfaceIndex": 7, "protocolNumber": 6 } }),
        )
        .await?;
    assert_eq!(filtered["totals"]["octets"], 5_000);
    assert_eq!(filtered["series"][0]["outOctets"], 5_000);
    assert_eq!(filtered["series"][0]["inOctets"], 0);

    // A site's: its devices', and nothing for a site without one.
    let site = api
        .summary(&owner, json!({ "networkSiteId": SITE }))
        .await?;
    assert_eq!(site["totals"]["octets"], 5_010);
    assert_eq!(column(&site["topDevices"], "name"), ["mumbai-core"]);
    let empty = api
        .summary(&owner, json!({ "networkSiteId": EMPTY_SITE }))
        .await?;
    assert_eq!(empty["totals"]["octets"], 0);
    assert_eq!(empty["sources"], json!([]));
    Ok(())
}

/// What a page shows is what the caller may read: the devices of their labels, and their flows.
#[tokio::test]
async fn a_caller_limited_to_labels_reads_their_devices_traffic_only() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    api.store(&[
        Flow::default(),
        Flow {
            device: EDGE,
            exporter: "10.0.9.9",
            source: ("10.7.7.7", "secret.dns.example"),
            ..Flow::default()
        },
    ])
    .await?;
    let office = api.member(vec![grant("ReadNetworkDevice", &[OFFICE_LABEL])])?;
    let summary = api.summary(&office, json!({})).await?;
    assert_eq!(column(&summary["topDevices"], "name"), ["mumbai-core"]);
    assert_eq!(column(&summary["sources"], "networkDeviceId"), [CORE]);
    assert_eq!(column(&summary["topSources"], "ip"), ["10.18.167.35"]);
    assert_eq!(api.find(&office, "secret").await?, Vec::<String>::new());

    // Another label's device is not there for them.
    let (status, refused) = api
        .ask("summary", &office, json!({ "networkDeviceId": EDGE }))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    assert_eq!(refused["message"], "Network device not found");
    let (status, refused) = api
        .ask(
            "summary",
            &office,
            json!({ "filters": { "hostIp": "fs01" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], "hostIp is not an IP address");
    Ok(())
}

#[tokio::test]
async fn an_address_is_found_by_any_name_it_has() -> TestResult {
    let Some(api) = Api::start().await? else {
        return Ok(());
    };
    let owner = api.member(vec![grant("ProjectOwner", &[])])?;
    let flow = Flow::default();
    api.store(&[
        Flow {
            octets: 9_000,
            ..flow.clone()
        },
        Flow {
            source: ("10.18.167.36", "printer.dns.example"),
            destination: ("10.9.0.9", ""),
            ..flow.clone()
        },
        Flow {
            source: ("10.42.0.7", ""),
            destination: ("10.0.0.2", ""),
            octets: 500,
            ..flow.clone()
        },
    ])
    .await?;
    for (query, found) in [
        // A name someone gave it, every word of it, whatever its case.
        (
            "saas payroll",
            &["203.0.113.10 Payroll SaaS address-name"][..],
        ),
        ("fs0", &["10.18.167.35 fs01 host"]),
        ("checkout", &["10.9.0.9 checkout-db cloud-resource"]),
        ("web", &["10.42.0.7 web-1 kubernetes-pod"]),
        // Of a device's addresses, the one with traffic in the window.
        ("mumbai-core", &["10.0.0.2 mumbai-core network-device"]),
        ("PRINTER", &["10.18.167.36 printer.dns.example dns"]),
        // An address typed is its own answer, named or not, when it has traffic.
        ("10.18.167.35", &["10.18.167.35 fs01 host"]),
        ("10.18.167.99", &[]),
        // Pattern characters are only text.
        ("%", &[]),
    ] {
        assert_eq!(api.find(&owner, query).await?, found, "{query}");
    }
    let (status, refused) = api.ask("find-address", &owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], "Type a name or an IP address to find.");
    Ok(())
}
