//! A device that its device manager imports and that sends telemetry too is one item in Inventory:
//! the device's, whichever of the two spoke last, and telemetry's once its connection is deleted.

use crate::otlp_service::Pipeline;
use chrono::Utc;
use ou_db_pg::query::virtual_column_sql;
use ou_domain_core::device_management::device::Provider;
use ou_domain_core::device_management::hosts::{record_hosts, release_connection};
use ou_domain_core::device_management::sync::{load_devices, Owner};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use ou_telemetry::otlp_codec::decode_metrics_json;
use ou_telemetry::service_resolution::PgTelemetryServiceStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A till of a store, in Esper and with a collector on it.
struct Till {
    pool: PgPool,
    owner: Owner,
}

impl Till {
    async fn enroll(pool: PgPool) -> TestResult<Self> {
        let project_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Stores', 'stores', 1)
               RETURNING "_id""#,
        )
        .fetch_one(&pool)
        .await?;
        let connection_id: Uuid = sqlx::query_scalar(
            r#"WITH connection AS (
                 INSERT INTO "DeviceManagementConnection"
                   ("projectId", "version", "name", "provider", "secrets")
                 VALUES ($1, 1, 'Esper', 'esper', 'sealed') RETURNING "_id")
               INSERT INTO "ManagedDevice" ("projectId", "connectionId", "version",
                 "providerDeviceId", "deviceName", "platform", "lastCheckInAt")
               SELECT $1, "_id", 1, 'd7', 'Till 7', 'android', now() FROM connection
               RETURNING "connectionId""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let owner = Owner {
            project_id,
            connection_id,
        };
        Ok(Self { pool, owner })
    }

    /// A read of the connection, as far as the item goes.
    async fn read(&self) -> TestResult {
        let devices = load_devices(&self.pool, self.owner).await?;
        record_hosts(
            &self.pool,
            self.owner,
            Provider::Esper,
            &devices,
            Utc::now(),
        )
        .await?;
        Ok(())
    }

    /// What the collector sends, to a server that has taken nothing of it yet.
    async fn report(&self) -> TestResult {
        let services = PgTelemetryServiceStore::new(self.pool.clone());
        let pipeline = Pipeline::over(Arc::new(services))?;
        let auth = AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                ingestion_key_id: Uuid::new_v4().to_string(),
                project_id: self.owner.project_id.to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                pinned_service_name: None,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                requests_per_minute_limit: None,
            },
            resolved_client_origin: None,
            counted: BatchCount::default(),
        };
        let attributes: Vec<Value> = [
            ("host.name", "Till 7"),
            ("os.type", "linux"),
            ("host.arch", "arm64"),
        ]
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
        .into();
        let at = Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let point = json!({ "timeUnixNano": at.to_string(), "asDouble": 60.0 });
        let uptime = json!({ "name": "system.uptime", "gauge": { "dataPoints": [point] } });
        let batch = json!({ "resourceMetrics": [{
            "resource": { "attributes": attributes },
            "scopeMetrics": [{ "metrics": [uptime] }],
        }] });
        let batch = decode_metrics_json(batch.to_string().as_bytes())?;
        pipeline
            .service
            .ingest_typed_metrics(&auth, &batch, None)
            .await?;
        Ok(())
    }

    /// Its one item: the source, the record, the Status, its ID at Esper, what only the collector
    /// says, and the host whose incidents and alerts the item's pages show.
    async fn item(&self) -> TestResult<Value> {
        let status = virtual_column_sql("InventoryItem", "inventoryStatus", "i")
            .ok_or("an item has a status")?;
        let sql = format!(
            r#"SELECT jsonb_build_object('source', i."source", 'record', i."resourceType",
                 'device', (SELECT "deviceName" FROM "ManagedDevice" WHERE "_id" = i."resourceId"),
                 'status', {status}, 'id', i."descriptiveAttributes" ->> 'esper.device.id',
                 'arch', i."descriptiveAttributes" ->> 'host.arch',
                 'host', (SELECT "hostIdentifier" FROM "Host" AS h WHERE h."projectId" = $1
                            AND h."hostIdentifier" = i."identifyingAttributes" ->> 'host.name'))
               FROM "InventoryItem" AS i WHERE i."projectId" = $1"#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.owner.project_id)
            .fetch_one(&self.pool)
            .await?)
    }
}

#[tokio::test]
async fn a_managed_device_that_sends_telemetry_stays_its_device_managers() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let till = Till::enroll(pool).await?;
    till.read().await?;
    let imported = json!({
        "source": "inventory", "record": "ManagedDevice", "device": "Till 7", "status": "live",
        "id": "d7", "arch": null, "host": null,
    });
    assert_eq!(till.item().await?, imported);

    let reported = json!({
        "source": "inventory", "record": "ManagedDevice", "device": "Till 7", "status": "live",
        "id": "d7", "arch": "arm64", "host": "till 7",
    });
    till.report().await?;
    assert_eq!(till.item().await?, reported);
    till.read().await?;
    till.report().await?;
    assert_eq!(till.item().await?, reported);

    release_connection(&till.pool, till.owner).await?;
    sqlx::query(r#"DELETE FROM "ManagedDevice""#)
        .execute(&till.pool)
        .await?;
    till.report().await?;
    let of_telemetry = json!({
        "source": "discovered", "record": "Host", "device": null, "status": "live", "id": null,
        "arch": "arm64", "host": "till 7",
    });
    assert_eq!(till.item().await?, of_telemetry);
    Ok(())
}
