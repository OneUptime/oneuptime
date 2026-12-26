//! Whose an address is when two shops number their networks alike, for everything that goes by
//! an address (#18701): the names and details that a finished scan read, an ARP table, SNMP
//! traps, syslog and flows. The other shop's router is added at `10.0.0.1`. This shop has one
//! there too, which nobody has added, so what this shop's probe finds and hears at that address
//! is not of the other shop's router; what the other shop's probe finds and hears there is.

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::auto_import::PROCESS_AUTO_IMPORT_RULES;
use ou_domain_core::network_mac_learning::{learn_from_bindings, Reader};
use ou_domain_core::network_parity::register_network_hooks;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_monitor::probe_flow_syslog::{build_network_flow_v1_rows, build_probe_syslog_logs};
use ou_monitor::snmp_trap_routing::{file_snmp_trap, lookup_device_tiers_by_probe_and_source};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

/// A site, and the probe that is its default probe.
#[derive(Clone, Copy)]
struct Site {
    id: Uuid,
    probe: Uuid,
}

struct Retail {
    pool: PgPool,
    project: Uuid,
}

impl Retail {
    async fn new(pool: PgPool) -> Result<Self, sqlx::Error> {
        let project = sqlx::query_scalar(
            r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Retail', 'retail')
               RETURNING "_id""#,
        )
        .fetch_one(&pool)
        .await?;
        Ok(Self { pool, project })
    }

    async fn site(&self, name: &str) -> Result<Site, sqlx::Error> {
        let probe: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Probe" ("version", "projectId", "name", "slug", "key", "probeVersion")
               VALUES (1, $1, $2, $2, $2, '18.8.0') RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        let id = sqlx::query_scalar(
            r#"INSERT INTO "NetworkSite" ("version", "projectId", "probeId", "name", "slug")
               VALUES (1, $1, $2, $3, $3) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(probe)
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        Ok(Site { id, probe })
    }

    /// A device of `site` that discovery could only name by its address, polled by `probe`.
    async fn device(
        &self,
        site: Site,
        probe: Option<Uuid>,
        address: &str,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "NetworkDevice" ("version", "projectId", "siteId", "probeId", "name",
                 "slug", "hostname", "discoveredName", "discoveredNameSource", "monitoringMethod")
               VALUES (1, $1, $2, $3, $4, 'device-' || gen_random_uuid(), $4, $4, 'address',
                 'Probe')
               RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(site.id)
        .bind(probe)
        .bind(address)
        .fetch_one(&self.pool)
        .await
    }

    async fn row(&self, device: Uuid) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT to_jsonb(d) FROM "NetworkDevice" d WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(&self.pool)
            .await
    }

    /// The probe of `site` scans the network and finds a router at `10.0.0.1`, and the ARP table
    /// of a switch of `site` names the router's MAC address.
    async fn find_the_router(&self, site: Site, name: &str, mac: &str) -> Result<(), TestError> {
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("version", "projectId", "probeId",
                 "cidr", "status", "completedAt", "respondedHostCount", "discoveredDevices")
               VALUES (3, $1, $2, '10.0.0.0/24', 'Completed', now() - interval '1 hour', 1, $3)"#,
        )
        .bind(self.project)
        .bind(site.probe)
        .bind(json!([{
            "ipAddress": "10.0.0.1", "snmpReachable": true, "sysName": name,
            "dnsHostname": format!("{name}.example.com"), "serialNumber": format!("SN-{name}"),
        }]))
        .execute(&self.pool)
        .await?;
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
        register_network_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::new(service), cache);
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_core::register_executors(&mut registry, &deps);
        let job = PROCESS_AUTO_IMPORT_RULES;
        let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
        let run = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
        registry.resolve(spec).execute(spec, &run).await?;

        let reader = Reader::NetworkDevice {
            id: Uuid::new_v4(),
            name: "Switch".to_string(),
        };
        let table = [(mac.to_string(), "10.0.0.1".to_string())];
        let site = Some(site.id);
        learn_from_bindings(&self.pool, self.project, site, &table, &reader, Utc::now()).await?;
        Ok(())
    }

    /// The devices that a trap, a syslog message and a flow from `address` are stored for when
    /// `probe` hears them. `None` is the project itself, which keeps what no device sent.
    async fn heard(&self, probe: Uuid, address: &str) -> Result<[Vec<Option<Uuid>>; 3], TestError> {
        let (pool, project, now) = (&self.pool, self.project, Utc::now());
        let trap = json!({
            "sourceIpAddress": address, "trapOid": "1.3.6.1.6.3.1.1.5.3", "varbinds": [],
            "receivedAt": now.to_rfc3339(),
        });
        let senders = lookup_device_tiers_by_probe_and_source(pool, probe, address).await?;
        let filed = file_snmp_trap(pool, None, probe, &senders, &trap).await?;
        let of_project = filed.unmatched_project_id == Some(project);
        let of_devices = filed.matched_device_ids.into_iter().map(Some);
        let of_trap = of_devices.chain(of_project.then_some(None)).collect();

        let message = json!({
            "sourceIpAddress": address, "facility": 23, "severity": 3,
            "message": "Power supply 2 failed", "raw": "<187>Power supply 2 failed",
            "receivedAt": now.to_rfc3339(),
        });
        let logs = build_probe_syslog_logs(pool, probe, Some(project), &[message], now).await?;
        let of_message = logs.iter().map(|log| log.device_id).collect();

        let flow = json!({
            "exporterIpAddress": address, "sourceIpAddress": "10.0.0.50",
            "destinationIpAddress": "192.0.2.8", "sourcePort": 54321, "destinationPort": 443,
            "protocolNumber": 6, "octets": 1024, "packets": 10,
        });
        let project_id = Some(project);
        let rows =
            build_network_flow_v1_rows(pool, probe, project_id, &[flow], None, now, false).await?;
        let device = |row: &Value| {
            let id = row["networkDeviceId"]
                .as_str()
                .and_then(|id| id.parse().ok());
            id.filter(|id| *id != project)
        };
        Ok([of_trap, of_message, rows.iter().map(device).collect()])
    }
}

#[tokio::test]
async fn what_a_probe_finds_and_hears_at_an_address_is_of_the_device_it_knows_there(
) -> Result<(), TestError> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let retail = Retail::new(pool).await?;
    let [shop, other, office] = [
        retail.site("shop-1").await?,
        retail.site("shop-2").await?,
        retail.site("office").await?,
    ];
    let switch = retail.device(shop, None, "10.0.0.2").await?;
    let of_other = Some(other.probe);
    let other_switch = retail.device(other, of_other, "10.0.0.2").await?;
    let other_router = retail.device(other, of_other, "10.0.0.1").await?;
    let office_router = retail
        .device(office, Some(office.probe), "10.20.0.1")
        .await?;

    let before = retail.row(other_router).await?;
    retail
        .find_the_router(shop, "shop-1-router", "00:00:5e:00:53:01")
        .await?;
    assert_eq!(
        retail.row(other_router).await?,
        before,
        "this shop's scan and ARP table say nothing of the other shop's router"
    );
    retail
        .find_the_router(other, "shop-2-router", "00:00:5e:00:53:02")
        .await?;
    let found = retail.row(other_router).await?;
    assert_eq!(found["name"], json!("shop-2-router"));
    assert_eq!(found["dnsName"], json!("shop-2-router.example.com"));
    let serial_number = &found["discoveredDetails"]["serialNumber"]["value"];
    assert_eq!(*serial_number, json!("SN-shop-2-router"));
    assert_eq!(found["macAddress"], json!("00:00:5e:00:53:02"));

    let each = |device: Uuid| [(); 3].map(|()| vec![Some(device)]);
    let nobodys = [(); 3].map(|()| vec![None]);
    // A trap is a device's only when the probe that hears it polls the device.
    let but_the_trap = |device: Uuid| [vec![None], vec![Some(device)], vec![Some(device)]];
    for (probe, address, expected) in [
        (shop.probe, "10.0.0.1", nobodys.clone()),
        (shop.probe, "10.0.0.2", but_the_trap(switch)),
        (other.probe, "10.0.0.1", each(other_router)),
        (other.probe, "10.0.0.2", each(other_switch)),
        // Both shops have it, and the office's probe is in neither.
        (office.probe, "10.0.0.2", nobodys.clone()),
        // A router may send to the probe of another site, which has numbers of its own.
        (office.probe, "10.20.0.1", each(office_router)),
        (shop.probe, "10.20.0.1", but_the_trap(office_router)),
    ] {
        let heard = retail.heard(probe, address).await?;
        let by = [(shop, "shop-1"), (other, "shop-2"), (office, "office")];
        let by = by.iter().find(|(site, _)| site.probe == probe);
        let by = by.map(|(_, name)| *name);
        assert_eq!(heard, expected, "{address}, heard by the probe of {by:?}");
    }
    Ok(())
}
