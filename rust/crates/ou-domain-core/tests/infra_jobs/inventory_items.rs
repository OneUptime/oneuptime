//! The items of the asset inventory that copy a record (`TelemetryEntity:SyncInventoryEntities`),
//! as Node's `InventoryAssetDetailsPerSource`, `InventoryMirrorPostgres`, `InventoryMirrorOneRow`
//! and `InventoryEntityRegistry` tests pin them, and as a CMDB reads them:
//! `POST /api/inventory-item/get-list`.

use crate::support::{deps, keyless, logged_while, run_job, AnyError, TestResult};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::infra_jobs::inventory_items::{copy_records, SYNC_INVENTORY_ENTITIES};
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::find_job_spec;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

/// A project of the test's, a connection that writes its records, and its API as a member of
/// the project uses it.
struct Shop {
    pool: PgPool,
    project: Uuid,
    conn: PgConnection,
    api: Router,
    token: String,
}

impl Shop {
    async fn open(db: &TestPgDatabase, pool: PgPool) -> Result<Self, AnyError> {
        let mut conn = keyless(db).await?;
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" ("name", "slug", "version")
               VALUES ('Retail', 'retail-' || gen_random_uuid(), 1) RETURNING "_id""#,
        )
        .fetch_one(&mut conn)
        .await?;
        let member = Uuid::new_v4().to_string();
        let resolver = InMemoryAuthResolver::new("inventory-items-test");
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            &member,
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
            },
        );
        resolver.set_user_tenant_permissions(
            &member,
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: member,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let api = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig::default(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Self {
            pool,
            project,
            conn,
            api,
            token,
        })
    }

    /// A record of `table` with `columns`, beside those each record needs.
    async fn record(&mut self, table: &str, columns: Value) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        let mut row = json!({
            "_id": id, "projectId": self.project, "version": 1, "slug": id.to_string(),
            "createdAt": Utc::now(), "updatedAt": Utc::now(), "isArchived": false,
        });
        if let (Some(row), Some(columns)) = (row.as_object_mut(), columns.as_object()) {
            row.extend(columns.clone());
        }
        // The columns the row names, as the table types them; the others keep their defaults.
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1 AND $2::jsonb ? column_name::text",
        )
        .bind(table)
        .bind(&row)
        .fetch_all(&mut self.conn)
        .await?;
        let names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
        let names = names.join(", ");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({names})
               SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(&row)
        .execute(&mut self.conn)
        .await?;
        Ok(id)
    }

    async fn change(&mut self, sql: &str, id: Uuid) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&mut self.conn)
            .await?;
        Ok(())
    }

    /// One run of the job, and how many items it changed.
    async fn run(&self) -> Result<u64, AnyError> {
        let ran = run_job(&deps(&self.pool), SYNC_INVENTORY_ENTITIES).await?;
        Ok(ran?.records_processed)
    }

    /// The project's items that match `query`, as the API lists them, by the record each copies.
    async fn items(&self, query: Value) -> Result<HashMap<String, Value>, AnyError> {
        let body = json!({
            "query": query,
            "select": {
                "entityType": true, "displayName": true, "source": true, "resourceType": true,
                "resourceId": true, "identifyingAttributes": true, "descriptiveAttributes": true,
                "isArchived": true,
            },
        });
        let request = Request::post("/api/inventory-item/get-list?skip=0&limit=100")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header("tenantid", self.project.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?;
        let answer = self.api.clone().oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        let listed: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let items = listed["data"].as_array().cloned().unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| {
                let record = id_of(&item["identifyingAttributes"]["oneuptime.resource.id"]);
                (record, item)
            })
            .collect())
    }

    /// What the item of `record` says of it.
    async fn details(&self, record: Uuid) -> Result<Value, AnyError> {
        let items = self.items(json!({})).await?;
        let item = items
            .get(&record.to_string())
            .ok_or("the record has an item")?;
        Ok(item["descriptiveAttributes"].clone())
    }
}

/// An id as the API writes one, `{ "_type": "ObjectID", "value": ... }`, or as text.
fn id_of(id: &Value) -> String {
    let text = id.get("value").unwrap_or(id).as_str();
    text.unwrap_or_default().to_string()
}

const POLLED_AT: &str = "2026-10-28T09:58:00.000Z";

fn walked_switch() -> Value {
    json!({
        "name": "Core switch",
        "hostname": "10.20.0.1",
        "dnsName": "core-sw-01.corp.example.com",
        "sysName": "core-sw-01",
        "macAddress": "00:1b:54:c2:7a:01",
        "vendor": "Cisco",
        "deviceModel": "WS-C3850-48P",
        "serialNumber": "FOC1840X0AB",
        "firmwareVersion": "16.12.4",
        "softwareVersion": "16.12.04",
        "sysObjectId": "1.3.6.1.4.1.9.1.1745",
        "sysDescr": "Cisco IOS Software [Gibraltar], Catalyst L3 Switch Software, Version 16.12.4",
        "sysLocation": "DC1, Rack 14",
        "lastSnmpSeenAt": POLLED_AT,
    })
}

#[tokio::test]
async fn an_item_of_each_kind_says_what_its_record_does() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    let site = shop
        .record("NetworkSite", json!({ "name": "London DC1" }))
        .await?;
    let role = shop
        .record(
            "NetworkDeviceRole",
            json!({ "key": "accessSwitch", "name": "Access switch" }),
        )
        .await?;
    // The project's own name for a role the server works out by itself.
    shop.record(
        "NetworkDeviceRole",
        json!({ "key": "Firewall", "name": "Security appliance" }),
    )
    .await?;
    let mut switch = walked_switch();
    switch["siteId"] = json!(site);
    switch["networkDeviceRoleId"] = json!(role);
    let meraki = json!({
        "name": "10.241.124.1", "hostname": "10.241.124.1",
        "discoveredDetails": { "controller": {
            "provider": "meraki",
            "readBy": { "type": "networkController", "id": "1", "name": "Acme Retail" },
            "readAt": POLLED_AT,
            "values": { "name": "store-12-wan", "model": "MX85", "serialNumber": "Q2XX-5384-0001",
                        "macAddress": "aa:bb:cc:06:25:e8", "firmwareVersion": "wired-18-211-2",
                        "productType": "appliance", "address": "1 Example Street, Springfield" },
        } },
    });
    let sql_database = "/subscriptions/0/resourceGroups/shop/providers/Microsoft.Sql/servers/shop";
    let host = |name: &str| json!({ "name": name, "hostIdentifier": format!("{name}.example.com"), "osType": "linux", "osVersion": "Ubuntu 24.04" });
    let host_says = |name: &str| json!({ "host.name": format!("{name}.example.com"), "os.type": "linux", "os.version": "Ubuntu 24.04" });
    let records = [
        (
            "NetworkDevice",
            "network.device",
            switch,
            json!({
                "net.device.hostname": "10.20.0.1",
                "net.device.dns_name": "core-sw-01.corp.example.com",
                "host.name": "core-sw-01",
                "host.ip": "10.20.0.1",
                "host.mac": "00-1B-54-C2-7A-01",
                "device.manufacturer": "Cisco",
                "device.model.name": "WS-C3850-48P",
                "host.serial_number": "FOC1840X0AB",
                "device.firmware.version": "16.12.4",
                "os.name": "Cisco IOS XE",
                "os.version": "16.12.04",
                "os.description": walked_switch()["sysDescr"],
                "device.type": "Access switch",
                "device.location": "DC1, Rack 14",
                "oneuptime.site.name": "London DC1",
            }),
        ),
        (
            "NetworkDevice",
            "network.device",
            meraki,
            json!({
                "net.device.hostname": "10.241.124.1",
                "host.name": "store-12-wan",
                "host.ip": "10.241.124.1",
                "host.mac": "AA-BB-CC-06-25-E8",
                "device.manufacturer": "Cisco Meraki",
                "device.model.name": "MX85",
                "host.serial_number": "Q2XX-5384-0001",
                "device.firmware.version": "wired-18-211-2",
                "os.name": "Meraki MX firmware",
                "os.version": "18.211.2",
                "device.type": "Security appliance",
                "device.location": "1 Example Street, Springfield",
            }),
        ),
        (
            "CloudResource",
            "cloud.resource",
            json!({ "name": "shop", "cloudResourceKind": "resource", "resourceIdentifier": "a1b2c3",
                    "providerResourceId": sql_database, "cloudResourceType": "Microsoft.Sql/servers",
                    "cloudProvider": "azure", "cloudRegion": "westeurope", "cloudAccountId": "0" }),
            json!({ "cloud.resource.id": sql_database, "cloud.resource.type": "Microsoft.Sql/servers",
                    "cloud.provider": "azure", "cloud.region": "westeurope", "cloud.account.id": "0" }),
        ),
        // An environment that telemetry named: its own identifier, and no type.
        (
            "CloudResource",
            "cloud.resource",
            json!({ "name": "checkout", "cloudResourceKind": "environment", "resourceIdentifier": "aws-eks-checkout",
                    "providerResourceId": "arn:aws:eks:example", "cloudResourceType": "eks",
                    "cloudProvider": "aws", "cloudRegion": "eu-west-1" }),
            json!({ "cloud.resource.id": "aws-eks-checkout", "cloud.provider": "aws", "cloud.region": "eu-west-1" }),
        ),
        (
            "ServerlessFunction",
            "serverless.function",
            json!({ "name": "resize", "functionIdentifier": "resize-images", "cloudProvider": "aws",
                    "cloudRegion": "eu-west-1", "runtimeName": "nodejs", "cloudAccountId": "123456789012" }),
            json!({ "faas.name": "resize-images", "cloud.provider": "aws", "cloud.region": "eu-west-1",
                    "process.runtime.name": "nodejs" }),
        ),
        (
            "RumApplication",
            "rum.application",
            json!({ "name": "Shop", "appIdentifier": "shop-web", "clientType": "browser", "sdkLanguage": "webjs" }),
            json!({ "rum.app.id": "shop-web", "rum.client.type": "browser", "telemetry.sdk.language": "webjs" }),
        ),
        (
            "IoTDevice",
            "iot.device",
            json!({ "name": "Freezer 3", "iotFleetId": Uuid::new_v4(), "kind": "Device", "externalId": "freezer-3",
                    "deviceType": "thermometer", "firmwareVersion": "2.1.0", "lastSeenAt": POLLED_AT }),
            json!({ "device.id": "freezer-3", "device.type": "thermometer", "device.firmware.version": "2.1.0" }),
        ),
        (
            "DockerHost",
            "docker.host",
            host("build-1"),
            host_says("build-1"),
        ),
        (
            "PodmanHost",
            "podman.host",
            host("edge-1"),
            host_says("edge-1"),
        ),
    ];
    let mut expected = Vec::new();
    for (table, entity_type, columns, says) in records {
        let name = columns["name"].clone();
        let id = shop.record(table, columns).await?;
        expected.push((id, table, entity_type, name, says));
    }

    assert_eq!(shop.run().await?, 9);
    let items = shop.items(json!({})).await?;
    assert_eq!(items.len(), 9, "{items:#?}");
    for (id, table, entity_type, name, says) in expected {
        let item = items.get(&id.to_string()).ok_or("the record has an item")?;
        assert_eq!(item["descriptiveAttributes"], says, "{table}");
        assert_eq!(item["entityType"], entity_type);
        assert_eq!(item["displayName"], name);
        assert_eq!(item["resourceType"], table);
        assert_eq!(item["source"], "inventory");
        assert_eq!(item["isArchived"], false);
        assert_eq!(
            item["identifyingAttributes"],
            json!({ "oneuptime.resource.id": id.to_string() })
        );
    }
    Ok(())
}

#[tokio::test]
async fn what_changes_or_is_cleared_changes_the_item_with_the_next_run() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    // An empty value is left out from the start.
    let function = shop
        .record(
            "ServerlessFunction",
            json!({ "name": "resize", "functionIdentifier": "resize-images", "cloudProvider": "  ",
                    "cloudRegion": "", "runtimeName": "nodejs" }),
        )
        .await?;
    let device = shop.record("NetworkDevice", walked_switch()).await?;
    assert_eq!(shop.run().await?, 2);
    assert_eq!(
        shop.details(function).await?,
        json!({ "faas.name": "resize-images", "process.runtime.name": "nodejs" })
    );
    assert_eq!(
        shop.details(device).await?["host.serial_number"],
        "FOC1840X0AB"
    );
    let written_at = |pool: PgPool| async move {
        sqlx::query_scalar::<_, DateTime<Utc>>(
            r#"SELECT "updatedAt" FROM "InventoryItem" ORDER BY "updatedAt" DESC LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await
    };
    let first = written_at(shop.pool.clone()).await?;
    assert_eq!(shop.run().await?, 0, "nothing new to say");
    assert_eq!(written_at(shop.pool.clone()).await?, first);

    // The device was replaced by another one, whose maker's table says no serial number.
    shop.change(
        r#"UPDATE "NetworkDevice" SET "name" = 'Core switch 2', "serialNumber" = NULL,
             "deviceModel" = 'C9300L-24P', "sysLocation" = '' WHERE "_id" = $1"#,
        device,
    )
    .await?;
    shop.change(
        r#"UPDATE "ServerlessFunction" SET "runtimeName" = NULL WHERE "_id" = $1"#,
        function,
    )
    .await?;
    assert_eq!(shop.run().await?, 2);
    let details = shop.details(device).await?;
    assert_eq!(details["device.model.name"], "C9300L-24P");
    assert_eq!(details.get("host.serial_number"), None);
    assert_eq!(details.get("device.location"), None);
    assert_eq!(
        shop.details(function).await?,
        json!({ "faas.name": "resize-images" })
    );
    let named = shop
        .items(json!({ "displayName": "Core switch 2" }))
        .await?;
    assert!(named.contains_key(&device.to_string()));
    Ok(())
}

#[tokio::test]
async fn an_archived_item_stays_archived_and_one_taken_back_stays_in_the_list() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    let device = shop.record("NetworkDevice", walked_switch()).await?;
    shop.run().await?;
    shop.change(
        r#"UPDATE "InventoryItem" SET "isArchived" = TRUE WHERE "resourceId" = $1"#,
        device,
    )
    .await?;
    // A run that writes the item leaves it archived too.
    shop.change(
        r#"UPDATE "NetworkDevice" SET "sysLocation" = 'DC2' WHERE "_id" = $1"#,
        device,
    )
    .await?;
    assert_eq!(shop.run().await?, 1);
    let archived = shop.items(json!({ "isArchived": true })).await?;
    assert_eq!(archived.len(), 1);
    assert_eq!(shop.details(device).await?["device.location"], "DC2");

    shop.change(
        r#"UPDATE "InventoryItem" SET "isArchived" = FALSE WHERE "resourceId" = $1"#,
        device,
    )
    .await?;
    shop.run().await?;
    assert_eq!(shop.items(json!({ "isArchived": false })).await?.len(), 1);

    // An archived device is not copied, and its item stays as it is, in the list or out of it.
    shop.change(
        r#"UPDATE "NetworkDevice" SET "isArchived" = TRUE, "sysLocation" = 'DC3' WHERE "_id" = $1"#,
        device,
    )
    .await?;
    assert_eq!(shop.run().await?, 0);
    assert_eq!(shop.items(json!({ "isArchived": false })).await?.len(), 1);
    assert_eq!(shop.details(device).await?["device.location"], "DC2");
    Ok(())
}

#[tokio::test]
async fn the_item_of_a_record_that_is_gone_goes_with_it_unless_somebody_wrote_on_it() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    let mut hosts = HashMap::new();
    for (name, custom_fields) in [
        ("kept", Value::Null),
        ("gone", Value::Null),
        (
            "gone-with-empty-fields",
            json!({ "assetTag": "", "owner": null, "racks": [] }),
        ),
        ("gone-with-an-asset-tag", json!({ "assetTag": "SRV-99" })),
        ("gone-and-described", Value::Null),
        ("gone-and-linked", Value::Null),
    ] {
        let id = shop
            .record(
                "DockerHost",
                json!({ "name": name, "hostIdentifier": name }),
            )
            .await?;
        hosts.insert(name, (id, custom_fields));
    }
    shop.run().await?;
    let mut keys = HashMap::new();
    for (name, (id, custom_fields)) in &hosts {
        let key: String = sqlx::query_scalar(
            r#"UPDATE "InventoryItem" SET "customFields" = $2 WHERE "resourceId" = $1 RETURNING "entityKey""#,
        )
        .bind(id)
        .bind(custom_fields)
        .fetch_one(&shop.pool)
        .await?;
        keys.insert(*name, key);
        if *name != "kept" {
            shop.change(r#"DELETE FROM "DockerHost" WHERE "_id" = $1"#, *id)
                .await?;
        }
    }
    sqlx::query(r#"UPDATE "InventoryItem" SET "description" = 'Rack 4' WHERE "entityKey" = $1"#)
        .bind(&keys["gone-and-described"])
        .execute(&shop.pool)
        .await?;
    // What the inventory drew between two of them, and what a person did.
    for (from, to, source) in [
        ("gone", "kept", "discovered"),
        ("kept", "gone-with-an-asset-tag", "discovered"),
        ("gone-and-linked", "gone-with-empty-fields", "discovered"),
        ("gone-and-linked", "kept", "manual"),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" ("projectId", "version", "fromEntityKey",
                 "toEntityKey", "relationshipType", "source")
               VALUES ($1, 1, $2, $3, 'depends-on', $4)"#,
        )
        .bind(shop.project)
        .bind(&keys[from])
        .bind(&keys[to])
        .bind(source)
        .execute(&mut shop.conn)
        .await?;
    }

    assert_eq!(shop.run().await?, 5);
    let left: HashMap<String, Value> = shop.items(json!({})).await?;
    let is_archived = |name: &str| {
        left.get(&hosts[name].0.to_string())
            .map(|item| item["isArchived"].clone())
    };
    assert_eq!(is_archived("kept"), Some(json!(false)));
    assert_eq!(is_archived("gone"), None);
    assert_eq!(is_archived("gone-with-empty-fields"), None);
    assert_eq!(is_archived("gone-with-an-asset-tag"), Some(json!(true)));
    assert_eq!(is_archived("gone-and-described"), Some(json!(true)));
    assert_eq!(is_archived("gone-and-linked"), Some(json!(true)));
    let drawn: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "fromEntityKey", "source" FROM "InventoryItemRelationship" ORDER BY "source""#,
    )
    .fetch_all(&shop.pool)
    .await?;
    let left = [("kept", "discovered"), ("gone-and-linked", "manual")];
    assert_eq!(
        drawn,
        left.map(|(from, source)| (keys[from].clone(), source.to_string()))
    );
    assert_eq!(shop.run().await?, 0, "archived once");
    Ok(())
}

#[tokio::test]
async fn an_item_somebody_takes_back_after_its_record_is_gone_stays_in_the_list() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    let host = |name: &str| json!({ "name": name, "hostIdentifier": name });
    shop.record("DockerHost", host("build-1")).await?;
    let gone_before = shop.record("DockerHost", host("build-2")).await?;
    shop.run().await?;
    sqlx::query(r#"UPDATE "InventoryItem" SET "customFields" = '{ "assetTag": "SRV-99" }'"#)
        .execute(&shop.pool)
        .await?;
    // An earlier version archived this one, and left it naming its record.
    shop.change(
        r#"UPDATE "InventoryItem" SET "isArchived" = TRUE, "archivedAt" = '2026-10-01T08:00:00Z'
           WHERE "resourceId" = $1"#,
        gone_before,
    )
    .await?;
    sqlx::query(r#"DELETE FROM "DockerHost""#)
        .execute(&mut shop.conn)
        .await?;

    assert_eq!(shop.run().await?, 2);
    let archived = shop.items(json!({ "isArchived": true })).await?;
    assert_eq!(archived.len(), 2);
    for item in archived.values() {
        assert_eq!(item["resourceType"], Value::Null, "{item}");
        assert_eq!(item["resourceId"], Value::Null, "{item}");
    }
    let archived_before: Vec<String> = sqlx::query_scalar(
        r#"SELECT "displayName" FROM "InventoryItem" WHERE "archivedAt" = '2026-10-01T08:00:00Z'"#,
    )
    .fetch_all(&shop.pool)
    .await?;
    assert_eq!(archived_before, ["build-2"]);

    // Whether they are in the list is up to people from now on.
    for is_archived in [false, true] {
        sqlx::query(r#"UPDATE "InventoryItem" SET "isArchived" = $1"#)
            .bind(is_archived)
            .execute(&shop.pool)
            .await?;
        assert_eq!(shop.run().await?, 0);
        let items = shop.items(json!({ "isArchived": is_archived })).await?;
        assert_eq!(items.len(), 2, "archived: {is_archived}");
    }
    Ok(())
}

#[tokio::test]
async fn more_records_than_one_page_are_all_copied_and_all_taken_away() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    sqlx::query(
        r#"INSERT INTO "PodmanHost" ("projectId", "version", "name", "slug", "hostIdentifier")
           SELECT $1, 1, 'edge-' || n, 'edge-' || n, 'edge-' || n FROM generate_series(1, 2001) AS n"#,
    )
    .bind(shop.project)
    .execute(&mut shop.conn)
    .await?;
    assert_eq!(shop.run().await?, 2001);
    // An item that says it all already is not even locked.
    assert_eq!(shop.run().await?, 0);
    let touched: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "InventoryItem" WHERE xmax <> 0"#)
            .fetch_one(&shop.pool)
            .await?;
    assert_eq!(touched, 0);
    sqlx::query(r#"DELETE FROM "PodmanHost" WHERE "name" <> 'edge-7'"#)
        .execute(&mut shop.conn)
        .await?;
    assert_eq!(shop.run().await?, 2000);
    let left = shop.items(json!({})).await?;
    let names: Vec<&Value> = left.values().map(|item| &item["displayName"]).collect();
    assert_eq!(names, [&json!("edge-7")]);
    Ok(())
}

/// The cache of a server without Valkey, in which the time of a run is up as soon as it has
/// kept its place: each run gets through one page.
struct TimeForOnePage {
    cache: LocalCacheBackend,
    deadline: Mutex<JobDeadline>,
}

#[async_trait]
impl CacheBackend for TimeForOnePage {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.cache.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let time_is_up = DeadlineReason::Timeout("its time is up".into());
        self.deadline.lock().end(time_is_up);
        self.cache.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(key).await
    }
}

impl TimeForOnePage {
    /// The kind each run stopped at, up to the run that came to the end.
    async fn runs(&self, pool: &PgPool) -> Result<Vec<String>, AnyError> {
        let mut stopped_at = Vec::new();
        for _ in 0..100 {
            let deadline = JobDeadline::none();
            *self.deadline.lock() = deadline.clone();
            let (_, logged) = logged_while(copy_records(pool, self, &deadline)).await?;
            let stop = logged.iter().find_map(|line| {
                let (_, at) = line.split_once("its time was up at ")?;
                Some(at.split_once(';')?.0.to_string())
            });
            match stop {
                Some(at) => stopped_at.push(at),
                None => return Ok(stopped_at),
            }
        }
        Err("no run came to the end".into())
    }
}

#[tokio::test]
async fn runs_whose_time_is_up_go_on_from_each_other_to_the_last_kind() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    let switch = shop
        .record(
            "NetworkDevice",
            json!({ "name": "core-1", "hostname": "core-1" }),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource"
               ("projectId", "version", "name", "slug", "resourceIdentifier")
           SELECT $1, 1, 'vm-' || n, 'vm-' || n, 'vm-' || n FROM generate_series(1, 1001) AS n"#,
    )
    .bind(shop.project)
    .execute(&mut shop.conn)
    .await?;
    let host = json!({ "name": "edge-1", "hostIdentifier": "edge-1" });
    shop.record("PodmanHost", host).await?;
    let count = r#"SELECT count(*) FROM "InventoryItem""#;
    let cache = TimeForOnePage {
        cache: LocalCacheBackend::new(8),
        deadline: Mutex::new(JobDeadline::none()),
    };
    // Each run stops at the page after its own. A kind has one of records and one of items.
    let stops = |pages_of_cloud_resources| {
        let kinds = [
            ("NetworkDevice", 1),
            ("CloudResource", pages_of_cloud_resources),
            ("ServerlessFunction", 2),
            ("RumApplication", 2),
            ("IoTDevice", 2),
            ("DockerHost", 2),
            ("PodmanHost", 2),
        ];
        kinds.map(|(kind, pages)| vec![kind; pages]).concat()
    };

    assert_eq!(cache.runs(&shop.pool).await?, stops(4));
    let copied: i64 = sqlx::query_scalar(count).fetch_one(&shop.pool).await?;
    assert_eq!(copied, 1003);

    // The next run starts with the first kind again.
    shop.change(
        r#"UPDATE "NetworkDevice" SET "name" = 'core-2' WHERE "_id" = $1"#,
        switch,
    )
    .await?;
    for gone in [
        r#"DELETE FROM "CloudResource""#,
        r#"DELETE FROM "PodmanHost""#,
    ] {
        sqlx::query(gone).execute(&mut shop.conn).await?;
    }
    assert_eq!(cache.runs(&shop.pool).await?, stops(3));
    let left = shop.items(json!({})).await?;
    let names: Vec<&Value> = left.values().map(|item| &item["displayName"]).collect();
    assert_eq!(names, [&json!("core-2")]);
    let left: i64 = sqlx::query_scalar(count).fetch_one(&shop.pool).await?;
    assert_eq!(left, 1);
    Ok(())
}

#[test]
fn a_run_has_the_time_until_just_before_the_next_one() {
    let limit = find_job_spec(SYNC_INVENTORY_ENTITIES, false).map(|job| job.timeout_ms);
    assert_eq!(limit, Some(14 * 60 * 1000));
}

#[tokio::test]
async fn a_kind_that_cannot_be_copied_does_not_stop_the_others() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut shop = Shop::open(&db, pool).await?;
    // One kind that cannot be read, and the last, which cannot be written.
    for sql in [
        r#"ALTER TABLE "CloudResource" RENAME TO "CloudResourceMoved""#,
        r#"ALTER TABLE "InventoryItem" ADD CHECK ("entityType" <> 'podman.host')"#,
    ] {
        sqlx::query(sql).execute(&mut shop.conn).await?;
    }
    let cache = LocalCacheBackend::new(8);
    // The run after one that ended with a failure starts with the first kind too.
    for name in ["build-1", "build-2"] {
        let record = json!({ "name": name, "hostIdentifier": name });
        let host = shop.record("DockerHost", record.clone()).await?;
        shop.record("PodmanHost", record).await?;
        let run = JobDeadline::none();
        let (changed, logged) = logged_while(copy_records(&shop.pool, &cache, &run)).await?;
        assert_eq!(changed, 1);
        assert_eq!(shop.details(host).await?, json!({ "host.name": name }));
        let errors: Vec<&String> = logged
            .iter()
            .filter(|line| line.contains("ERROR"))
            .collect();
        assert_eq!(errors.len(), 2, "{logged:?}");
        assert!(errors[0].contains("CloudResource"), "{logged:?}");
        assert!(errors[1].contains("PodmanHost"), "{logged:?}");
    }
    Ok(())
}
