//! The first poll since somebody pressed Refresh on a network device copies the device to its
//! item in the inventory at once, as Node's `NetworkInventoryUtilRefreshCopy` test pins it. The
//! others leave that to the copy of every record, every fifteen minutes.

use chrono::{DateTime, Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{CoreDomainConfig, CoreDomainState, InMemoryCoreStore};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::records::MonitorRecords;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// A probe that polls the devices of a project, and what judges its polls.
struct Site {
    pool: PgPool,
    project: Uuid,
    probe: Uuid,
    evaluator: PgMonitorEvaluator,
}

/// When a device was asked to be read again, and what its polls did before.
#[derive(Clone, Copy)]
struct Asked {
    refresh_at: Option<DateTime<Utc>>,
    polled_at: Option<DateTime<Utc>>,
    monitoring_method: Option<&'static str>,
}

impl Site {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let (project, probe) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Retail', $1::text)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
               VALUES ($1, 1, $2, 'Store probe', $1::text, 'store-probe-key', '1.0.0')"#,
        )
        .bind(probe)
        .bind(project)
        .execute(&pool)
        .await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let core = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("refresh-copy-test")),
            Arc::new(InMemoryCoreStore::new()),
        );
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(CoreStatusWriter::new(Arc::new(core))),
            MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new()),
            Arc::new(LocalCacheBackend::new(64)),
        );
        Ok(Self {
            pool,
            project,
            probe,
            evaluator,
        })
    }

    async fn device(&self, asked: Asked) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname",
                 "probeId", "serialNumber", "refreshRequestedAt", "lastPolledAt", "lastPollReceivedAt",
                 "monitoringMethod")
               VALUES ($1, 1, $2, 'Core switch', $1::text, 'core-sw.example.com', $3, 'FOC1840X0AB', $4, $5, $5,
                 COALESCE($6, 'Probe'))"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.probe)
        .bind(asked.refresh_at)
        .bind(asked.polled_at)
        .bind(asked.monitoring_method)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A poll of the device that arrived at `at`, read `serial_number` and found the device's
    /// name at `address`.
    async fn poll(
        &self,
        device: Uuid,
        (serial_number, address): (&str, &str),
        at: DateTime<Utc>,
    ) -> TestResult {
        let port = |index: u32, mac: &str| {
            json!({ "interfaceIndex": index, "name": format!("Gi1/0/{index}"), "interfaceType": 6,
                    "macAddress": mac, "isAdministrativelyUp": true, "isOperationallyUp": true })
        };
        let report = json!({
            "networkDeviceId": device.to_string(),
            "pollMode": "snmp",
            "isOnline": true,
            "pingResponse": { "isReachable": true, "responseTimeInMs": 2,
                              "resolvedHost": "core-sw.example.com", "resolvedAddress": address },
            "snmpResponse": {
                "interfaces": [port(2, "00:18:0a:00:00:02"), port(1, "00:18:0a:00:00:01")],
                "isOnline": true,
                "systemInfo": { "sysName": "core-sw-01", "sysDescr": "Meraki MS225-48LP" },
                "entityInfo": { "manufacturer": "Cisco Meraki", "modelName": "MS225-48LP",
                                "serialNumber": serial_number },
            },
        });
        process_network_device_poll(&self.pool, None, &self.evaluator, self.probe, report, at)
            .await?;
        Ok(())
    }

    /// What the device's item says, when it has one.
    async fn item(&self, device: Uuid) -> Result<Option<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "descriptiveAttributes" FROM "InventoryItem"
               WHERE "entityType" = 'network.device' AND "resourceId" = $1"#,
        )
        .bind(device)
        .fetch_optional(&self.pool)
        .await
    }

    async fn serial_number(&self, device: Uuid) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(&self.pool)
            .await
    }
}

#[tokio::test]
async fn the_first_poll_since_a_refresh_copies_the_device_to_its_item() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let site = Site::new(pool).await?;
    let now = Utc::now();
    let asked = Asked {
        refresh_at: Some(now - Duration::minutes(1)),
        polled_at: Some(now - Duration::minutes(10)),
        monitoring_method: None,
    };
    for polled_at in [asked.polled_at, None] {
        let device = site.device(Asked { polled_at, ..asked }).await?;
        site.poll(device, ("Q2SW-0002", "192.0.2.7"), now).await?;
        let item = site.item(device).await?.ok_or("the device has an item")?;
        assert_eq!(item["host.serial_number"], "Q2SW-0002");
        assert_eq!(item["device.model.name"], "MS225-48LP");
        assert_eq!(item["host.name"], "core-sw-01");
        assert_eq!(item["host.ip"], "192.0.2.7");
        assert_eq!(item["host.mac"], "00-18-0A-00-00-01");
        // The next poll answers nobody's question.
        let later = now + Duration::minutes(1);
        site.poll(device, ("Q2SW-0003", "192.0.2.8"), later).await?;
        assert_eq!(
            site.serial_number(device).await?.as_deref(),
            Some("Q2SW-0003")
        );
        let item = site.item(device).await?.ok_or("the device has an item")?;
        assert_eq!(item["host.serial_number"], "Q2SW-0002");
        assert_eq!(item["host.ip"], "192.0.2.7");
    }
    Ok(())
}

#[tokio::test]
async fn a_poll_that_answers_no_refresh_copies_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let site = Site::new(pool).await?;
    let now = Utc::now();
    let asked = Asked {
        refresh_at: Some(now - Duration::minutes(1)),
        polled_at: Some(now - Duration::minutes(10)),
        monitoring_method: None,
    };
    for (nobody_waits, why) in [
        (
            Asked {
                refresh_at: None,
                ..asked
            },
            "nobody asked",
        ),
        (
            Asked {
                polled_at: Some(now - Duration::seconds(30)),
                ..asked
            },
            "a poll has answered already",
        ),
        (
            Asked {
                polled_at: Some(now + Duration::minutes(1)),
                ..asked
            },
            "an older poll arrived late",
        ),
        (
            Asked {
                monitoring_method: Some("Monitor"),
                ..asked
            },
            "its monitor checks it",
        ),
    ] {
        let device = site.device(nobody_waits).await?;
        site.poll(device, ("Q2SW-0002", "192.0.2.7"), now).await?;
        assert_eq!(site.item(device).await?, None, "{why}");
    }
    Ok(())
}

#[tokio::test]
async fn an_item_that_cannot_be_written_does_not_fail_the_poll() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let site = Site::new(pool).await?;
    let now = Utc::now();
    let device = site
        .device(Asked {
            refresh_at: Some(now),
            polled_at: None,
            monitoring_method: None,
        })
        .await?;
    sqlx::query(r#"ALTER TABLE "InventoryItem" RENAME TO "InventoryItemMoved""#)
        .execute(&site.pool)
        .await?;
    let answered = now + Duration::seconds(5);
    site.poll(device, ("Q2SW-0002", "192.0.2.7"), answered)
        .await?;
    assert_eq!(
        site.serial_number(device).await?.as_deref(),
        Some("Q2SW-0002")
    );
    Ok(())
}
