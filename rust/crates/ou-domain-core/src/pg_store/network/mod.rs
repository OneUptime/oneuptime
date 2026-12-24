//! The network inventory, in the tables Node keeps it in: network devices
//! (`NetworkDevice`), the links between them (`NetworkDeviceLink`) and their
//! sites (`NetworkSite`, with the maintenance events naming a site in
//! `ScheduledMaintenanceNetworkSite`); the devices the network's own tables
//! saw (`NetworkEndpoint`), each hidden from the map by a
//! `NetworkTopologySuppression` of its node; discovery imports
//! (`NetworkDeviceDiscoveryImport`); the appliance a device is (the serial
//! number Node writes on the device); hosts and their log sessions (`Host`,
//! `HostLogSession`); OpenStack project notices; cloud connections, the
//! stream keys they keep the hashes of, and the metrics added to the
//! resources they read (`CloudConnection.addedMetrics`); and the AI agents
//! of resources (`ResourceAiAgent`, and `KubernetesAiAgent` for a cluster).
//!
//! A device's status is whether it answered its last poll (`isReachable`):
//! up, down, or unknown until it is polled. A cloud connection streams from
//! when its current stream key was made until its streams are stopped. A site's active maintenance
//! windows are the maintenance events naming it that are not over, as Node
//! counts what keeps a site in use. A notice is named by the OpenStack
//! project it is for.
//!
//! Kept in no column, so read as nothing and not written: a device's
//! latency (Node reads its probe's metrics); the scan a discovered device
//! was found by (an endpoint is what a device's tables saw); how often an
//! import was retried in place (Node retries one as a new import naming
//! it); the cloud machine a host is and whether it needs attention (Node
//! works both out as each page asks, from what the host and the cloud's
//! inventory report); a log session's lines (sent to the browser as they
//! come); the hint of a stream key or an agent key; and how often an agent
//! was reset. Node's to set, so only read: a cloud connection's provider, a
//! notice's cloud and project, and what an endpoint is. Which serial numbers
//! are appliances Node reads from the traffic it stores in ClickHouse: here
//! a device holding a serial number is the appliance it names.

pub(super) use super::{
    failed, id_of, ms_of, optional_id, required_id, text, uuid_text, PgCoreStore, SYSTEM_ACTOR,
};
pub(super) use crate::cloud_host_links::{
    cloud_host_identity, cloud_vm_identity, ec2_instance_arn, link_cloud_hosts_to_vms,
    linked_host_json, linked_vm_json, CloudHostProvider, CloudMachineCandidate,
    CloudMachineIdentity, HostCloudCandidate, AZURE_VM_ID_PROPERTY, GCE_INSTANCE_ID_ATTRIBUTE,
};
pub(super) use crate::cloud_parity::{
    build_azure_stream_state, normalize_cloud_provider, read_cloud_added_metrics,
    rotate_cloud_stream_key_hashes, to_stored_cloud_added_metrics, CloudAddedMetric,
    CloudResourceMetricsContext, CloudResourceSibling, StreamKeyRotationOutcome,
    AZURE_ONLY_STREAMING_MESSAGE,
};
pub(super) use crate::cloud_reads::added_metric_readers::{readers_of_pg, CloudAddedMetricReaders};
pub(super) use crate::cloud_reads::collection::{CollectionConnection, CollectionTarget};
pub(super) use crate::cloud_reads::unreported::{UnreportedConnection, UnreportedTarget};
pub(super) use crate::shown_image_access::{
    build_pg_service, enrich_props_for_project, extract_row_uuid, is_access_refusal,
};
pub(super) use crate::state::{
    CloudConnectionRecord, HostLogSessionRecord, HostRecord, NetworkDeviceRecord,
    NetworkDiscoveredDeviceRecord, NetworkDiscoveryImportRecord, NetworkInventoryStore,
    NetworkSiteRecord, OpenStackNoticeRecord, ResourceAiAgentRecord,
};
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration, SecondsFormat, Utc};
pub(super) use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::postgres::PgRow;
pub(super) use sqlx::Row;
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod queries;
#[cfg(test)]
mod tests;

pub(crate) use queries::*;

#[async_trait]
impl NetworkInventoryStore for PgCoreStore {
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{DEVICES} ORDER BY d."createdAt" DESC, d."_id""#
        )))
        .bind(id_of(project_id))
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(device_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{DEVICES} AND d."_id" = $2"#
        )))
        .bind(id_of(project_id))
        .bind(id_of(device_id))
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.as_ref().map(device_of).transpose().map_err(failed)
    }

    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError> {
        let id = required_id(&device.id)?;
        let project = required_id(&device.project_id)?;
        let site = device.site_id.as_deref().map(required_id).transpose()?;
        let mut neighbors: Vec<Uuid> = Vec::new();
        for neighbor in &device.neighbor_device_ids {
            let neighbor = required_id(neighbor)?;
            if !neighbors.contains(&neighbor) {
                neighbors.push(neighbor);
            }
        }
        let name = device.name.trim();
        let slug = ou_db_pg::Slug::get_slug(
            if name.is_empty() {
                "network-device"
            } else {
                name
            },
            Some(100),
        );
        let mut tx = self.pool().begin().await.map_err(failed)?;
        sqlx::query(UPSERT_DEVICE)
            .bind(id)
            .bind(project)
            .bind(&device.name)
            .bind(&device.ip_address)
            .bind(site)
            .bind(reachable_of(&device.status))
            .bind(device.serial_number.as_deref())
            .bind(slug)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let is_the_projects: bool = sqlx::query_scalar(IS_THE_PROJECTS_DEVICE)
            .bind(id)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        if !is_the_projects {
            return Err(DomainError::NotFound(
                "Network device not found.".to_string(),
            ));
        }
        sqlx::query(UNLINK_NEIGHBORS)
            .bind(id)
            .bind(&neighbors)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(LINK_NEIGHBORS)
            .bind(id)
            .bind(project)
            .bind(&neighbors)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
        let rows = sqlx::query(SITES)
            .bind(id_of(project_id))
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        rows.iter()
            .map(site_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError> {
        let deleted = sqlx::query(DELETE_SITE)
            .bind(id_of(site_id))
            .bind(id_of(project_id))
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(deleted.rows_affected() > 0)
    }

    async fn list_empty_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        let rows = sqlx::query(LIST_EMPTY_SITES)
            .bind(id_of(project_id))
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| -> Result<(String, String), sqlx::Error> {
                Ok((
                    row.try_get::<Uuid, _>("_id")?.to_string(),
                    text(row, "name")?,
                ))
            })
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn delete_empty_network_sites(
        &self,
        project_id: &str,
        site_ids: &[String],
    ) -> Result<usize, DomainError> {
        let ids: Vec<Uuid> = site_ids.iter().filter_map(|s| id_of(s)).collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query(SOFT_DELETE_EMPTY_SITES)
            .bind(&ids)
            .bind(id_of(project_id))
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(usize::try_from(res.rows_affected()).unwrap_or(0))
    }

    async fn get_network_latency_matrix(&self, project_id: &str) -> Result<Value, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(json!({ "monitors": [], "probes": [], "cells": [] }));
        };
        let rows = sqlx::query(
            r#"SELECT mp."monitorId", m."name" AS "monitorName", mp."probeId",
                      p."name" AS "probeName", mp."lastMonitoringLog"
               FROM "MonitorProbe" mp
               JOIN "Monitor" m ON m."_id" = mp."monitorId" AND m."deletedAt" IS NULL
               JOIN "Probe" p ON p."_id" = mp."probeId" AND p."deletedAt" IS NULL
               WHERE mp."projectId" = $1
                 AND mp."deletedAt" IS NULL
                 AND mp."isEnabled" = true
                 AND m."networkDeviceId" IS NOT NULL
               ORDER BY m."name" ASC, p."name" ASC"#,
        )
        .bind(pid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut monitors_seen: HashSet<String> = HashSet::new();
        let mut probes_seen: HashSet<String> = HashSet::new();
        let mut monitors: Vec<Value> = Vec::new();
        let mut probes: Vec<Value> = Vec::new();
        let mut cells: Vec<Value> = Vec::new();

        for row in &rows {
            let mid = row
                .try_get::<Uuid, _>("monitorId")
                .map_err(failed)?
                .to_string();
            let mname = text(row, "monitorName").map_err(failed)?;
            let pr_id = row
                .try_get::<Uuid, _>("probeId")
                .map_err(failed)?
                .to_string();
            let pname = text(row, "probeName").map_err(failed)?;
            let last_log: Option<Value> = row.try_get("lastMonitoringLog").map_err(failed)?;

            if monitors_seen.insert(mid.clone()) {
                monitors.push(json!({ "id": mid, "name": mname }));
            }
            if probes_seen.insert(pr_id.clone()) {
                probes.push(json!({ "id": pr_id, "name": pname }));
            }

            let (rt, is_online, monitored_at) = extract_matrix_cell(last_log.as_ref());
            cells.push(json!({
                "monitorId": mid,
                "probeId": pr_id,
                "responseTimeInMs": rt,
                "isOnline": is_online,
                "monitoredAt": monitored_at,
            }));
        }

        Ok(json!({
            "monitors": monitors,
            "probes": probes,
            "cells": cells,
        }))
    }

    async fn list_controller_connection_names(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, String>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(HashMap::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", COALESCE("name", '')::text AS "name"
               FROM "NetworkControllerConnection"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in &rows {
            let id = row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string();
            let name = text(row, "name").map_err(failed)?;
            out.insert(id, name);
        }
        Ok(out)
    }

    async fn get_host_cloud_machine(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let (Some(pid), Some(hid)) = (id_of(project_id), id_of(host_id)) else {
            return Ok(None);
        };
        // As Node's `CloudHostLinks.vmOfHost`: the host's identity in its cloud, the VMs that
        // could be it and the hosts that claim its instance ID, linked one to one.
        let Some(host) = load_host_link_candidate(self.pool(), pid, hid).await? else {
            return Ok(None);
        };
        let Some(identity) = cloud_host_identity(&host) else {
            return Ok(None);
        };
        let vms = load_vms_of_identity(self.pool(), pid, &identity).await?;
        let claims = load_hosts_claiming(self.pool(), pid, &identity.instance_id).await?;
        let links = link_cloud_hosts_to_vms(&claims, &vms);
        Ok(vms
            .iter()
            .find(|vm| links.get(&vm.id) == Some(&host.id))
            .map(|vm| linked_vm_json(vm, &identity)))
    }

    async fn get_host_of_cloud_resource(
        &self,
        project_id: &str,
        cloud_resource_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let (Some(pid), Some(crid)) = (id_of(project_id), id_of(cloud_resource_id)) else {
            return Ok(None);
        };
        // As Node's `CloudHostLinks.hostOfVm`: the VM's identity in its cloud and the hosts that
        // claim its instance ID, linked one to one.
        let Some(vm) = load_vm_link_candidate(self.pool(), pid, crid).await? else {
            return Ok(None);
        };
        let Some(identity) = cloud_vm_identity(&vm) else {
            return Ok(None);
        };
        let hosts = load_hosts_claiming(self.pool(), pid, &identity.instance_id).await?;
        let links = link_cloud_hosts_to_vms(&hosts, std::slice::from_ref(&vm));
        Ok(links
            .get(&vm.id)
            .and_then(|host_id| hosts.iter().find(|host| &host.id == host_id))
            .map(linked_host_json))
    }

    async fn list_hosts_needing_attention(
        &self,
        project_id: &str,
    ) -> Result<(Vec<Value>, bool), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok((Vec::new(), false));
        };
        let rows = sqlx::query(
            r#"SELECT "_id", COALESCE("name", "hostIdentifier", '')::text AS "name",
                      COALESCE("hostIdentifier", '')::text AS "hostIdentifier",
                      "otelCollectorStatus", "lastSeenAt",
                      "latestDiskPercent"::float8 AS "latestDiskPercent",
                      "latestInodesPercent"::float8 AS "latestInodesPercent",
                      "latestMemoryPercent"::float8 AS "latestMemoryPercent",
                      "latestSwapPercent"::float8 AS "latestSwapPercent",
                      "latestLoadAverage15m"::float8 AS "latestLoadAverage15m",
                      "cpuCores", "failedSystemdUnitCount",
                      "collectorConfigStatus", "isCollectorHealthy"
               FROM "Host"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", false) = false
                 AND (
                   "otelCollectorStatus" = 'disconnected'
                   OR "lastSeenAt" IS NULL
                   OR "latestDiskPercent" > 85
                   OR "latestInodesPercent" > 85
                   OR "latestMemoryPercent" > 90
                   OR "latestSwapPercent" > 80
                   OR ("latestLoadAverage15m" IS NOT NULL AND "cpuCores" IS NOT NULL AND "cpuCores" > 0 AND "latestLoadAverage15m" > ("cpuCores" * 2))
                   OR COALESCE("failedSystemdUnitCount", 0) > 0
                   OR "collectorConfigStatus" = 'failed'
                   OR "isCollectorHealthy" = false
                 )
               ORDER BY "createdAt" DESC, "_id" ASC
               LIMIT 201"#,
        )
        .bind(pid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let is_truncated = rows.len() > 200;
        let hosts: Vec<Value> = rows
            .iter()
            .take(200)
            .map(|row| -> Result<Value, sqlx::Error> {
                let id = row.try_get::<Uuid, _>("_id")?.to_string();
                let name = text(row, "name")?;
                let host_identifier = text(row, "hostIdentifier")?;
                let reasons = collect_host_attention_reasons(row)?;
                Ok(json!({
                    "_id": id,
                    "id": id,
                    "name": name,
                    "hostname": host_identifier,
                    "hostIdentifier": host_identifier,
                    "reasons": reasons,
                    "reason": reasons.first().cloned(),
                }))
            })
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        Ok((hosts, is_truncated))
    }

    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError> {
        let rows = sqlx::query(ENDPOINTS)
            .bind(id_of(project_id))
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        rows.iter()
            .map(endpoint_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&device.id)?;
        let project = required_id(&device.project_id)?;
        let node = format!("endpoint:{id}");
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let is_the_projects: bool = sqlx::query_scalar(IS_THE_PROJECTS_ENDPOINT)
            .bind(id)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        if !is_the_projects {
            return Err(DomainError::NotFound(
                "Discovered device not found.".to_string(),
            ));
        }
        if device.hidden_from_map {
            let name = if device.hostname.trim().is_empty() {
                &device.ip_address
            } else {
                &device.hostname
            };
            sqlx::query(HIDE_ENDPOINT)
                .bind(project)
                .bind(&node)
                .bind(name.chars().take(MAX_NODE_NAME_LENGTH).collect::<String>())
                .bind(HIDDEN_FROM_LIST_REASON)
                .bind(SYSTEM_ACTOR)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        } else {
            sqlx::query(SHOW_ENDPOINT)
                .bind(project)
                .bind(&node)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{IMPORTS} AND i."_id" = $1"#
        )))
        .bind(id_of(import_id))
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.as_ref().map(import_of).transpose().map_err(failed)
    }

    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{IMPORTS} AND i."projectId" = $1 ORDER BY i."createdAt" DESC, i."_id""#
        )))
        .bind(id_of(project_id))
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(import_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&job.id)?;
        let project = required_id(&job.project_id)?;
        let scan = job.scan_id.as_deref().map(required_id).transpose()?;
        let retry_of = optional_id(job.retry_of_import_id.as_deref())?;
        let resume_count = i32::try_from(job.resume_count).unwrap_or(i32::MAX);
        let created_at = DateTime::from_timestamp_millis(job.created_at_ms)
            .ok_or_else(|| DomainError::BadData("createdAtMs is out of range.".to_string()))?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        sqlx::query(UPSERT_IMPORT)
            .bind(id)
            .bind(project)
            .bind(scan)
            .bind(&job.status)
            .bind(progress_of(job.imported_count))
            .bind(default_import_settings())
            .bind(retry_of)
            .bind(resume_count)
            .bind(SYSTEM_ACTOR)
            .bind(created_at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let is_the_projects: bool = sqlx::query_scalar(IS_THE_PROJECTS_IMPORT)
            .bind(id)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        if !is_the_projects {
            return Err(DomainError::NotFound(
                "Discovery import not found.".to_string(),
            ));
        }
        tx.commit().await.map_err(failed)
    }

    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError> {
        let rows = sqlx::query(APPLIANCES)
            .bind(id_of(project_id))
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                Ok(json!({
                    "applianceId": text(row, "serial")?,
                    "networkDeviceId": row.try_get::<Uuid, _>("_id")?.to_string(),
                }))
            })
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError> {
        let project = required_id(project_id)?;
        let device = device_id.as_deref().map(required_id).transpose()?;
        let serial = serial_key(appliance_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        if let Some(device) = device {
            let is_the_projects: bool = sqlx::query_scalar(IS_THE_PROJECTS_DEVICE)
                .bind(device)
                .bind(project)
                .fetch_one(&mut *tx)
                .await
                .map_err(failed)?;
            if !is_the_projects {
                return Err(DomainError::NotFound(
                    "Network device not found.".to_string(),
                ));
            }
        }
        // One appliance is one device.
        sqlx::query(UNLINK_APPLIANCE)
            .bind(project)
            .bind(&serial)
            .bind(device)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        if let Some(device) = device {
            sqlx::query(LINK_APPLIANCE)
                .bind(device)
                .bind(project)
                .bind(&serial)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{HOSTS} ORDER BY "createdAt" DESC, "_id""#
        )))
        .bind(id_of(project_id))
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(host_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(r#"{HOSTS} AND "_id" = $2"#)))
            .bind(id_of(project_id))
            .bind(id_of(host_id))
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.as_ref().map(host_of).transpose().map_err(failed)
    }

    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError> {
        let row = sqlx::query(HOST_LOG_SESSION)
            .bind(id_of(session_id))
            .bind(id_of(project_id))
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.map(|row| -> Result<HostLogSessionRecord, sqlx::Error> {
            Ok(HostLogSessionRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                host_id: row.try_get::<Uuid, _>("hostId")?.to_string(),
                host_identifier: row.try_get("hostIdentifier")?,
                started_at_ms: ms_of(&row, "startedAt")?,
                ended_at_ms: ms_of(&row, "overAt")?,
                created_at_ms: ms_of(&row, "createdAt")?,
                lines: Vec::new(),
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
        let row = sqlx::query(NOTICE)
            .bind(id_of(notice_id))
            .bind(id_of(project_id))
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.map(|row| -> Result<OpenStackNoticeRecord, sqlx::Error> {
            Ok(OpenStackNoticeRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                cloud_id: row.try_get::<Uuid, _>("openStackCloudId")?.to_string(),
                title: text(&row, "openStackProjectId")?,
                enabled: row.try_get("isEnabled")?,
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError> {
        let turned = sqlx::query(TURN_NOTICE)
            .bind(required_id(&notice.id)?)
            .bind(required_id(&notice.project_id)?)
            .bind(notice.enabled)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        if turned.rows_affected() == 0 {
            return Err(DomainError::NotFound(
                "OpenStack project notice not found.".to_string(),
            ));
        }
        Ok(())
    }

    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        let row = sqlx::query(CONNECTION)
            .bind(id_of(connection_id))
            .bind(id_of(project_id))
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.map(|row| -> Result<CloudConnectionRecord, sqlx::Error> {
            let hashes = row.try_get::<Option<Value>, _>("streamKeyHashes")?;
            let created_at = row.try_get::<Option<DateTime<Utc>>, _>("streamKeyCreatedAt")?;
            Ok(CloudConnectionRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                provider: text(&row, "provider")?,
                is_streaming: created_at.is_some(),
                stream_key_hash: current_stream_key(hashes.as_ref()).map(str::to_string),
                stream_key_hint: None,
                config: row.try_get("config")?,
                stream_key_hashes: hashes,
                stream_key_created_at: created_at
                    .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                stream_state: row.try_get("streamState")?,
                added_metrics: row.try_get("addedMetrics")?,
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn get_cloud_connection_as_caller(
        &self,
        project_id: &str,
        connection_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        let (Some(pid), Some(cid)) = (id_of(project_id), id_of(connection_id)) else {
            return Ok(None);
        };
        let Some(table) = find_table("CloudConnection") else {
            return self.get_cloud_connection(project_id, connection_id).await;
        };
        let enriched = enrich_props_for_project(self.pool(), props, project_id).await?;
        let pg_service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool().clone(), None)),
            PgServiceConfig::without_key(),
        );
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(cid.to_string()));
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        match pg_service
            .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
            .await
        {
            Ok(res) => {
                if res
                    .rows
                    .first()
                    .and_then(|r| extract_row_uuid(r.get("_id")))
                    .is_none()
                {
                    return Ok(None);
                }
            }
            Err(err) if is_access_refusal(&err) => {
                return Err(DomainError::NotAuthorized(err.to_string()));
            }
            Err(err) => {
                return Err(DomainError::Internal(format!(
                    "CloudConnection caller-scoped read failed: {err}"
                )));
            }
        }
        self.get_cloud_connection(project_id, connection_id).await
    }

    async fn rotate_cloud_stream_key(
        &self,
        project_id: &str,
        connection_id: &str,
        new_hash: &str,
        now_ms: i64,
        push_service_account: Option<&str>,
    ) -> Result<StreamKeyRotationOutcome, DomainError> {
        let cid = required_id(connection_id)?;
        let pid = required_id(project_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("{CONNECTION} FOR UPDATE")))
            .bind(cid)
            .bind(pid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        let existing_hashes = row
            .try_get::<Option<Value>, _>("streamKeyHashes")
            .map_err(failed)?;
        let (next_hashes, outcome) = rotate_cloud_stream_key_hashes(
            existing_hashes.as_ref(),
            new_hash,
            now_ms,
            push_service_account,
        );
        let created_dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
        sqlx::query(STREAM)
            .bind(cid)
            .bind(next_hashes)
            .bind(created_dt)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(outcome)
    }

    async fn start_azure_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
        host_subscription_id: &str,
        now_ms: i64,
    ) -> Result<String, DomainError> {
        let cid = required_id(connection_id)?;
        let pid = required_id(project_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("{CONNECTION} FOR UPDATE")))
            .bind(cid)
            .bind(pid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        let provider = text(&row, "provider").map_err(failed)?;
        if normalize_cloud_provider(&provider) != Some("azure") {
            return Err(DomainError::BadData(
                AZURE_ONLY_STREAMING_MESSAGE.to_string(),
            ));
        }
        let existing_state = row
            .try_get::<Option<Value>, _>("streamState")
            .map_err(failed)?;
        let existing_since = row
            .try_get::<Option<DateTime<Utc>>, _>("streamKeyCreatedAt")
            .map_err(failed)?;
        let next_state = build_azure_stream_state(existing_state.as_ref(), host_subscription_id)?;
        let started_dt = existing_since.unwrap_or_else(|| {
            DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now)
        });
        sqlx::query(STREAM_AZURE)
            .bind(cid)
            .bind(next_state)
            .bind(started_dt)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(started_dt.to_rfc3339_opts(SecondsFormat::Millis, true))
    }

    async fn stop_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<(), DomainError> {
        let cid = required_id(connection_id)?;
        let pid = required_id(project_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let exists = sqlx::query(sqlx::AssertSqlSafe(format!("{CONNECTION} FOR UPDATE")))
            .bind(cid)
            .bind(pid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
        if exists.is_none() {
            return Err(DomainError::NotFound(
                "Cloud connection not found.".to_string(),
            ));
        }
        sqlx::query(STOP_STREAM)
            .bind(cid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn get_cloud_resource_collection_target(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Option<CollectionTarget>, DomainError> {
        let (Some(pid), Some(rid)) = (id_of(project_id), id_of(resource_id)) else {
            return Ok(None);
        };
        // The connection of the resource's own project, not deleted (`loadTarget`).
        let row = sqlx::query(
            r#"SELECT r."createdAt", r."providerResourceId", r."telemetryAttributes",
                      COALESCE(r."cloudProvider", '')::text AS "cloudProvider",
                      c."_id" AS "connectionId",
                      COALESCE(c."provider", '')::text AS "connectionProvider",
                      COALESCE(c."isEnabled", FALSE) AS "isEnabled",
                      c."lastPullResult", c."lastSuccessfulPullAt", c."lastError", c."pullState"
               FROM "CloudResource" r
               LEFT JOIN "CloudConnection" c
                 ON c."_id" = r."cloudConnectionId" AND c."projectId" = r."projectId"
                AND c."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(rid)
        .bind(pid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let connection_id: Option<Uuid> = row.try_get("connectionId").map_err(failed)?;
        let connection = match connection_id {
            Some(_) => Some(CollectionConnection {
                provider: row.try_get("connectionProvider").map_err(failed)?,
                is_enabled: row.try_get("isEnabled").map_err(failed)?,
                last_pull_result: row.try_get("lastPullResult").map_err(failed)?,
                last_successful_pull_at: row.try_get("lastSuccessfulPullAt").map_err(failed)?,
                last_error: row.try_get("lastError").map_err(failed)?,
                pull_state: row.try_get("pullState").map_err(failed)?,
            }),
            None => None,
        };
        Ok(Some(CollectionTarget {
            provider: row.try_get("cloudProvider").map_err(failed)?,
            created_at: row.try_get("createdAt").map_err(failed)?,
            provider_resource_id: row.try_get("providerResourceId").map_err(failed)?,
            telemetry_attributes: row.try_get("telemetryAttributes").map_err(failed)?,
            connection,
        }))
    }

    async fn get_cloud_resource_unreported_target(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Option<UnreportedTarget>, DomainError> {
        let (Some(pid), Some(rid)) = (id_of(project_id), id_of(resource_id)) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."createdAt",
                      COALESCE(r."cloudProvider", '')::text AS "cloudProvider",
                      COALESCE(r."cloudResourceType", '')::text AS "cloudResourceType",
                      COALESCE(r."cloudAccountId", '')::text AS "cloudAccountId",
                      COALESCE(r."cloudRegion", '')::text AS "cloudRegion",
                      r."providerResourceId",
                      r."telemetryAttributes",
                      c."_id" AS "connectionId",
                      COALESCE(c."provider", '')::text AS "connectionProvider",
                      COALESCE(c."isEnabled", FALSE) AS "isEnabled",
                      c."lastPullResult",
                      c."pullState",
                      c."streamKeyCreatedAt",
                      c."streamSummary"
               FROM "CloudResource" r
               LEFT JOIN "CloudConnection" c
                 ON c."_id" = r."cloudConnectionId"
                AND c."projectId" = r."projectId"
                AND c."deletedAt" IS NULL
               WHERE r."_id" = $1
                 AND r."projectId" = $2
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(rid)
        .bind(pid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let connection_id: Option<Uuid> = row.try_get("connectionId").map_err(failed)?;
        let connection = match connection_id {
            Some(_) => Some(UnreportedConnection {
                provider: row.try_get("connectionProvider").map_err(failed)?,
                is_enabled: row.try_get("isEnabled").map_err(failed)?,
                last_pull_result: row.try_get("lastPullResult").map_err(failed)?,
                pull_state: row.try_get("pullState").map_err(failed)?,
                stream_key_created_at: row.try_get("streamKeyCreatedAt").map_err(failed)?,
                stream_summary: row.try_get("streamSummary").map_err(failed)?,
            }),
            None => None,
        };
        Ok(Some(UnreportedTarget {
            provider: row.try_get("cloudProvider").map_err(failed)?,
            resource_type: row.try_get("cloudResourceType").map_err(failed)?,
            account_id: row.try_get("cloudAccountId").map_err(failed)?,
            region: row.try_get("cloudRegion").map_err(failed)?,
            created_at: row.try_get("createdAt").map_err(failed)?,
            provider_resource_id: row.try_get("providerResourceId").map_err(failed)?,
            telemetry_attributes: row.try_get("telemetryAttributes").map_err(failed)?,
            connection,
        }))
    }

    async fn find_cloud_added_metric_readers_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        key: &str,
        props: &InteractionProps,
        records: Option<Arc<PgService>>,
        billing_enabled: bool,
    ) -> Result<CloudAddedMetricReaders, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Err(DomainError::BadData(
                crate::cloud_reads::added_metric_readers::CLOUD_RESOURCE_NOT_FOUND_MESSAGE
                    .to_string(),
            ));
        };
        let Some(rid) = id_of(resource_id) else {
            return Err(DomainError::BadData(
                crate::cloud_reads::added_metric_readers::CLOUD_RESOURCE_NOT_FOUND_MESSAGE
                    .to_string(),
            ));
        };
        let service = records.unwrap_or_else(|| {
            Arc::new(build_pg_service(
                self.pool(),
                self.encryption_secret.as_deref().unwrap_or_default(),
                self.previous_encryption_secret.as_deref(),
                billing_enabled,
            ))
        });
        readers_of_pg(self.pool(), &service, pid, rid, key, props).await
    }

    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let (Some(pid), Some(rid)) = (id_of(project_id), id_of(resource_id)) else {
            return Ok(None);
        };
        // Caller-scoped read through PgService enforces table permissions + @AccessControlColumn("labels").
        let Some(table) = find_table("CloudResource") else {
            return Ok(None);
        };
        let enriched = enrich_props_for_project(self.pool(), props, project_id).await?;
        let pg_service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool().clone(), None)),
            PgServiceConfig::without_key(),
        );
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(rid.to_string()));
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        match pg_service
            .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
            .await
        {
            Ok(res) => {
                if res
                    .rows
                    .first()
                    .and_then(|r| extract_row_uuid(r.get("_id")))
                    .is_none()
                {
                    return Ok(None);
                }
            }
            Err(err) if is_access_refusal(&err) => {
                return Err(DomainError::NotAuthorized(err.to_string()));
            }
            Err(err) => {
                return Err(DomainError::Internal(format!(
                    "CloudResource caller-scoped read failed: {err}"
                )));
            }
        }

        let res_row = sqlx::query(
            r#"SELECT r."_id", r."projectId", COALESCE(r."name", '')::text AS "name",
                      COALESCE(r."cloudProvider", '')::text AS "cloudProvider",
                      COALESCE(r."cloudResourceType", '')::text AS "cloudResourceType",
                      r."cloudAccountId", r."cloudRegion", r."providerResourceId",
                      r."telemetryAttributes", r."cloudConnectionId",
                      c."provider" AS "connProvider", c."addedMetrics", c."config" AS "connConfig"
               FROM "CloudResource" r
               LEFT JOIN "CloudConnection" c
                 ON c."_id" = r."cloudConnectionId" AND c."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(rid)
        .bind(pid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = res_row else {
            return Ok(None);
        };

        let conn_provider: Option<String> = row.try_get("connProvider").map_err(failed)?;
        let res_provider = text(&row, "cloudProvider").map_err(failed)?;
        let provider = normalize_cloud_provider(conn_provider.as_deref().unwrap_or(&res_provider))
            .unwrap_or("aws")
            .to_string();
        let resource_type = text(&row, "cloudResourceType").map_err(failed)?;
        let connection_uuid: Option<Uuid> = row.try_get("cloudConnectionId").map_err(failed)?;
        let added_json: Option<Value> = row.try_get("addedMetrics").map_err(failed)?;
        let conn_config: Option<Value> = row.try_get("connConfig").map_err(failed)?;
        let read_interval = conn_config
            .as_ref()
            .and_then(|c| {
                c.get("pollIntervalInMinutes")
                    .or_else(|| c.get("readIntervalInMinutes"))
            })
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
            .unwrap_or(5);
        let added_metrics = read_cloud_added_metrics(added_json.as_ref());

        let sibling_resources: Vec<CloudResourceSibling> = if let Some(cid) = connection_uuid {
            let sib_rows = sqlx::query(
                r#"SELECT "_id", "cloudAccountId", "cloudRegion", "providerResourceId",
                          "telemetryAttributes"
                   FROM "CloudResource"
                   WHERE "projectId" = $1 AND "cloudConnectionId" = $2
                     AND lower(COALESCE("cloudResourceType", '')) = lower($3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, "_id" ASC
                   LIMIT 10000"#,
            )
            .bind(pid)
            .bind(cid)
            .bind(&resource_type)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            sib_rows
                .iter()
                .map(|sr| -> Result<CloudResourceSibling, sqlx::Error> {
                    Ok(CloudResourceSibling {
                        id: sr.try_get::<Uuid, _>("_id")?.to_string(),
                        account_id: sr.try_get("cloudAccountId")?,
                        region: sr.try_get("cloudRegion")?,
                        provider_resource_id: sr.try_get("providerResourceId")?,
                        telemetry_attributes: sr.try_get("telemetryAttributes")?,
                    })
                })
                .collect::<Result<_, _>>()
                .map_err(failed)?
        } else {
            vec![CloudResourceSibling {
                id: rid.to_string(),
                account_id: row.try_get("cloudAccountId").map_err(failed)?,
                region: row.try_get("cloudRegion").map_err(failed)?,
                provider_resource_id: row.try_get("providerResourceId").map_err(failed)?,
                telemetry_attributes: row.try_get("telemetryAttributes").map_err(failed)?,
            }]
        };

        Ok(Some(CloudResourceMetricsContext {
            resource_id: rid.to_string(),
            project_id: pid.to_string(),
            name: text(&row, "name").map_err(failed)?,
            provider,
            resource_type,
            account_id: row.try_get("cloudAccountId").map_err(failed)?,
            region: row.try_get("cloudRegion").map_err(failed)?,
            provider_resource_id: row.try_get("providerResourceId").map_err(failed)?,
            telemetry_attributes: row.try_get("telemetryAttributes").map_err(failed)?,
            connection_id: connection_uuid.map(|u| u.to_string()),
            read_interval_in_minutes: read_interval,
            added_metrics,
            sibling_resources,
        }))
    }

    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        let pid = required_id(project_id)?;
        let conn_uuid = if let Some(cid) = connection_id {
            required_id(cid)?
        } else {
            let rid = required_id(resource_id)?;
            let cid: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "cloudConnectionId" FROM "CloudResource"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
            .flatten();
            cid.ok_or_else(|| {
                DomainError::BadData(
                    "This resource has no cloud connection to save added metrics on.".to_string(),
                )
            })?
        };
        let stored = to_stored_cloud_added_metrics(&metrics);
        sqlx::query(ADDED_METRICS)
            .bind(conn_uuid)
            .bind(stored)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn upsert_cloud_connection(
        &self,
        conn: CloudConnectionRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&conn.id)?;
        let project = required_id(&conn.project_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("{CONNECTION} FOR UPDATE")))
            .bind(id)
            .bind(project)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        let hashes = row
            .try_get::<Option<Value>, _>("streamKeyHashes")
            .map_err(failed)?;
        let streaming_since = row
            .try_get::<Option<DateTime<Utc>>, _>("streamKeyCreatedAt")
            .map_err(failed)?;
        let now = Utc::now();
        // Stopping a connection's streams stops its keys working, as Node's
        // `stopStreaming` does; otherwise a new key replaces the current one,
        // and streams from when it is made, as Node's `createStreamKey`
        // writes it.
        let stopping = streaming_since.is_some() && !conn.is_streaming;
        let (next_hashes, key_made) = match conn.stream_key_hash.as_deref() {
            Some(_) if stopping => (None, false),
            None => (None, false),
            Some(hash) if current_stream_key(hashes.as_ref()) == Some(hash) => {
                (hashes.clone(), false)
            }
            Some(hash) => (Some(rotated_stream_keys(hashes.as_ref(), hash, now)), true),
        };
        let next_since = if key_made {
            Some(now)
        } else {
            conn.is_streaming.then(|| streaming_since.unwrap_or(now))
        };
        sqlx::query(STREAM)
            .bind(id)
            .bind(next_hashes)
            .bind(next_since)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(resource) = id_of(resource_id) else {
            return Ok(Vec::new());
        };
        let added: Option<Option<Value>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "addedMetrics" FROM ({RESOURCE_CONNECTION}) AS "read""#
        )))
        .bind(resource)
        .bind(id_of(project_id))
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        Ok(metric_names(
            &added_metrics(added.flatten().as_ref()),
            &resource,
        ))
    }

    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError> {
        let resource = required_id(resource_id)?;
        let project = required_id(project_id)?;
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{RESOURCE_CONNECTION} FOR UPDATE OF c"#
        )))
        .bind(resource)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?
        .ok_or_else(|| DomainError::NotFound("Cloud resource not found.".to_string()))?;
        let read = || -> Result<(Uuid, String, Option<Value>, String), sqlx::Error> {
            Ok((
                row.try_get("_id")?,
                text(&row, "provider")?,
                row.try_get("addedMetrics")?,
                text(&row, "resourceType")?,
            ))
        };
        let (connection, provider, added, resource_type) = read().map_err(failed)?;
        let additions = added_metrics(added.as_ref());
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut kept: Vec<Value> = additions
            .iter()
            .filter(|a| added_to(a, &resource).is_none())
            .cloned()
            .collect();
        let mut named: Vec<&str> = Vec::new();
        for name in &metrics {
            if named.contains(&name.as_str()) {
                continue;
            }
            named.push(name);
            let addition = additions
                .iter()
                .find(|a| added_to(a, &resource) == Some(name.as_str()))
                .cloned()
                .unwrap_or_else(|| {
                    // Only what the Rust release knows of it: Node reads no
                    // addition without its aggregation, so it skips this one.
                    json!({
                        "key": format!(
                            "{RESOURCE_SCOPE}|{}|{resource}||{}",
                            resource_type.trim().to_lowercase(),
                            name.trim().to_lowercase()
                        ),
                        "provider": provider,
                        "scope": RESOURCE_SCOPE,
                        "resourceType": resource_type,
                        "cloudResourceId": resource.to_string(),
                        "name": name,
                        "unit": "",
                        "addedAt": now,
                    })
                });
            kept.push(addition);
        }
        sqlx::query(ADDED_METRICS)
            .bind(connection)
            .bind(json!({ "metrics": kept }))
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        Some(self.pool())
    }

    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
        let Some(agents) = AgentTable::of(resource_type) else {
            return Ok(None);
        };
        let (table, pick, _, _) = agents.row();
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "keyHash", "connectionStatus" FROM "{table}"
               WHERE "projectId" = $1 AND {pick} AND "deletedAt" IS NULL"#
        )))
        .bind(id_of(project_id))
        .bind(id_of(resource_id))
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.map(|row| -> Result<ResourceAiAgentRecord, sqlx::Error> {
            Ok(ResourceAiAgentRecord {
                project_id: project_id.to_string(),
                resource_type: resource_type.to_string(),
                resource_id: resource_id.to_string(),
                connected: text(&row, "connectionStatus")? == CONNECTED,
                agent_key_hash: row.try_get("keyHash")?,
                agent_key_hint: None,
                reset_count: 0,
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError> {
        let agents = AgentTable::of(&record.resource_type).ok_or_else(unknown_resource_type)?;
        let project = required_id(&record.project_id)?;
        let resource = required_id(&record.resource_id)?;
        let status = if record.connected {
            CONNECTED
        } else {
            DISCONNECTED
        };
        let (table, pick, columns, values) = agents.row();
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let changed = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "keyHash" = $3, "connectionStatus" = $4,
               "version" = "version" + CASE WHEN ("keyHash", "connectionStatus")
                 IS DISTINCT FROM ($3, $4) THEN 1 ELSE 0 END,
               "updatedAt" = CASE WHEN ("keyHash", "connectionStatus")
                 IS DISTINCT FROM ($3, $4) THEN now() ELSE "updatedAt" END
               WHERE "projectId" = $1 AND {pick} AND "deletedAt" IS NULL"#
        )))
        .bind(project)
        .bind(resource)
        .bind(record.agent_key_hash.as_deref())
        .bind(status)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if changed.rows_affected() == 0 {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "projectId", {columns}, "keyHash",
                   "connectionStatus", "createdByActorType", "version", "createdAt", "updatedAt")
                   VALUES (gen_random_uuid(), $1, {values}, $3, $4, $5, 1, now(), now())"#
            )))
            .bind(project)
            .bind(resource)
            .bind(record.agent_key_hash.as_deref())
            .bind(status)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }
}
