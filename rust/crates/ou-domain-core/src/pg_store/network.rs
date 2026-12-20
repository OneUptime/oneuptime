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

use super::{
    failed, id_of, ms_of, optional_id, required_id, text, uuid_text, PgCoreStore, SYSTEM_ACTOR,
};
use crate::cloud_host_links::{
    cloud_host_identity, cloud_vm_identity, ec2_instance_arn, link_cloud_hosts_to_vms,
    linked_host_json, linked_vm_json, CloudHostProvider, CloudMachineCandidate,
    CloudMachineIdentity, HostCloudCandidate, AZURE_VM_ID_PROPERTY, GCE_INSTANCE_ID_ATTRIBUTE,
};
use crate::cloud_parity::{
    build_azure_stream_state, normalize_cloud_provider, read_cloud_added_metrics,
    rotate_cloud_stream_key_hashes, to_stored_cloud_added_metrics, CloudAddedMetric,
    CloudResourceMetricsContext, CloudResourceSibling, StreamKeyRotationOutcome,
    AZURE_ONLY_STREAMING_MESSAGE,
};
use crate::cloud_reads::added_metric_readers::{readers_of_pg, CloudAddedMetricReaders};
use crate::cloud_reads::collection::{CollectionConnection, CollectionTarget};
use crate::cloud_reads::unreported::{UnreportedConnection, UnreportedTarget};
use crate::shown_image_access::{
    build_pg_service, enrich_props_for_project, extract_row_uuid, is_access_refusal,
};
use crate::state::{
    CloudConnectionRecord, HostLogSessionRecord, HostRecord, NetworkDeviceRecord,
    NetworkDiscoveredDeviceRecord, NetworkDiscoveryImportRecord, NetworkInventoryStore,
    NetworkSiteRecord, OpenStackNoticeRecord, ResourceAiAgentRecord,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// A device that answered its last poll.
const UP: &str = "Up";
/// A device that did not.
const DOWN: &str = "Down";
/// A device not polled yet.
const UNKNOWN: &str = "Unknown";

/// What a suppression hiding a discovered device says (Node's
/// `HIDDEN_FROM_LIST_REASON`).
const HIDDEN_FROM_LIST_REASON: &str = "Hidden from the map on the Discovered Devices list.";

/// The most of a name a suppression's `nodeName` keeps.
const MAX_NODE_NAME_LENGTH: usize = 100;

/// The longest serial number Node takes (`MAX_SERIAL_LENGTH`).
const MAX_SERIAL_LENGTH: usize = 64;

/// What Node says of an appliance serial number it cannot take.
const NOT_A_SERIAL_MESSAGE: &str = "deviceSerial is not a serial number";

/// The resource type whose agent is a Kubernetes cluster's.
const KUBERNETES_CLUSTER: &str = "kubernetes-cluster";

/// Every other resource an AI agent is for (Node's `AiResourceType`), with
/// the name its agent calls it by (`agentAlias`).
const AI_RESOURCE_TYPES: [(&str, &str); 13] = [
    ("DockerHost", "docker"),
    ("PodmanHost", "podman"),
    ("DockerSwarmCluster", "docker-swarm"),
    ("ProxmoxCluster", "proxmox"),
    ("VMwareVCenter", "vmware"),
    ("CephCluster", "ceph"),
    ("DatabaseServer", "database"),
    ("Host", "host"),
    ("AwsAccount", "aws"),
    ("AzureSubscription", "azure"),
    ("GoogleCloudProject", "gcp"),
    ("OpenStackCloud", "openstack"),
    ("XcpNgPool", "xcp-ng"),
];

/// Other names Node takes for a resource type (`EXTRA_AGENT_ALIASES`).
const EXTRA_AGENT_ALIASES: [(&str, &str); 6] = [
    ("swarm", "DockerSwarmCluster"),
    ("vcenter", "VMwareVCenter"),
    ("db", "DatabaseServer"),
    ("google-cloud", "GoogleCloudProject"),
    ("xcpng", "XcpNgPool"),
    ("xen-orchestra", "XcpNgPool"),
];

/// An agent that registered and has not signed off.
const CONNECTED: &str = "connected";
/// Any other.
const DISCONNECTED: &str = "disconnected";

/// How long a replaced stream key keeps working, in hours (Node's
/// `CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS`).
const REPLACED_STREAM_KEY_HOURS: i64 = 24;

/// The most replaced stream keys kept working
/// (`CLOUD_STREAM_MAX_PREVIOUS_KEYS`).
const MAX_REPLACED_STREAM_KEYS: usize = 3;

/// A metric added to one resource (`CloudAddedMetricScope.Resource`).
const RESOURCE_SCOPE: &str = "resource";

/// A device, with the devices its links run to, oldest link first.
const DEVICES: &str = r#"
    SELECT d."_id", d."projectId", d."name", d."hostname", d."siteId", d."isReachable",
      d."serialNumber",
      ARRAY(SELECT l."toDeviceId" FROM "NetworkDeviceLink" l
        JOIN "NetworkDevice" n ON n."_id" = l."toDeviceId" AND n."deletedAt" IS NULL
        WHERE l."fromDeviceId" = d."_id" AND l."deletedAt" IS NULL
        ORDER BY l."createdAt", l."_id") AS "neighborDeviceIds"
    FROM "NetworkDevice" d
    WHERE d."projectId" = $1 AND d."deletedAt" IS NULL"#;

const UPSERT_DEVICE: &str = r#"
    INSERT INTO "NetworkDevice" AS d ("_id", "projectId", "name", "hostname", "siteId",
      "isReachable", "serialNumber", "slug", "createdByActorType", "version", "createdAt", "updatedAt")
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, now(), now())
    ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
      "hostname" = EXCLUDED."hostname", "siteId" = EXCLUDED."siteId",
      "isReachable" = EXCLUDED."isReachable",
      "serialNumber" = COALESCE(EXCLUDED."serialNumber", d."serialNumber"),
      "version" = d."version" + 1, "updatedAt" = now()
    WHERE d."projectId" = EXCLUDED."projectId" AND d."deletedAt" IS NULL
      AND (d."name", d."hostname", d."siteId", d."isReachable", d."serialNumber")
        IS DISTINCT FROM (EXCLUDED."name", EXCLUDED."hostname", EXCLUDED."siteId",
        EXCLUDED."isReachable", COALESCE(EXCLUDED."serialNumber", d."serialNumber"))"#;

const IS_THE_PROJECTS_DEVICE: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkDevice"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// The links from a device to live devices it no longer names.
const UNLINK_NEIGHBORS: &str = r#"
    DELETE FROM "NetworkDeviceLink" l
    WHERE l."fromDeviceId" = $1 AND l."deletedAt" IS NULL AND NOT (l."toDeviceId" = ANY($2))
      AND EXISTS (SELECT 1 FROM "NetworkDevice" n
        WHERE n."_id" = l."toDeviceId" AND n."deletedAt" IS NULL)"#;

/// A link from a device to each device of its project it names and has
/// none to yet, made in the order they are named.
const LINK_NEIGHBORS: &str = r#"
    INSERT INTO "NetworkDeviceLink" ("_id", "projectId", "fromDeviceId", "toDeviceId",
      "createdByActorType", "version", "createdAt", "updatedAt")
    SELECT gen_random_uuid(), $2, $1, n."_id", $4, 1,
      now() + o."at" * interval '1 microsecond', now()
    FROM unnest($3::uuid[]) WITH ORDINALITY AS o("id", "at")
    JOIN "NetworkDevice" n ON n."_id" = o."id" AND n."projectId" = $2 AND n."deletedAt" IS NULL
    WHERE NOT EXISTS (SELECT 1 FROM "NetworkDeviceLink" l
      WHERE l."fromDeviceId" = $1 AND l."toDeviceId" = n."_id" AND l."deletedAt" IS NULL)"#;

/// A site, with the maintenance events naming it that are not over.
const SITES: &str = r#"
    SELECT s."_id", s."projectId", s."name", s."parentSiteId",
      s."latitude"::float8 AS "latitude", s."longitude"::float8 AS "longitude",
      (SELECT count(*) FROM "ScheduledMaintenanceNetworkSite" j
        JOIN "ScheduledMaintenance" m ON m."_id" = j."scheduledMaintenanceId"
          AND m."projectId" = s."projectId" AND m."deletedAt" IS NULL
          AND (m."endsAt" IS NULL OR m."endsAt" > now())
        WHERE j."networkSiteId" = s."_id") AS "maintenanceWindows"
    FROM "NetworkSite" s
    WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
    ORDER BY s."createdAt" DESC, s."_id""#;

/// Node's full 7-table `NetworkSiteUsage` predicates (`#14160`):
/// 1. `NetworkDevice` (including archived; `deletedAt IS NULL`)
/// 2. `NetworkSite` child (`parentSiteId`, NO `deletedAt IS NULL` filter — deleted children still hold FK)
/// 3. `NetworkEndpoint` (`deletedAt IS NULL`)
/// 4. `NetworkSiteLink` (`fromSiteId` OR `toSiteId`, `deletedAt IS NULL`)
/// 5. `NetworkSiteAssignmentRule` (`deletedAt IS NULL`)
/// 6. `NetworkDeviceNamingRuleSite` JOIN `NetworkDeviceNamingRule` (`deletedAt IS NULL`)
/// 7. `ScheduledMaintenanceNetworkSite` JOIN `ScheduledMaintenance` (`deletedAt IS NULL`, active/upcoming)
macro_rules! site_not_in_use_clauses {
    () => {
        r#"
      AND NOT EXISTS (SELECT 1 FROM "NetworkDevice" nd WHERE nd."siteId" = s."_id" AND nd."deletedAt" IS NULL)
      AND NOT EXISTS (SELECT 1 FROM "NetworkSite" child WHERE child."parentSiteId" = s."_id")
      AND NOT EXISTS (SELECT 1 FROM "NetworkEndpoint" ep WHERE ep."siteId" = s."_id" AND ep."deletedAt" IS NULL)
      AND NOT EXISTS (SELECT 1 FROM "NetworkSiteLink" lk WHERE (lk."fromSiteId" = s."_id" OR lk."toSiteId" = s."_id") AND lk."deletedAt" IS NULL)
      AND NOT EXISTS (SELECT 1 FROM "NetworkSiteAssignmentRule" ar WHERE ar."siteId" = s."_id" AND ar."deletedAt" IS NULL)
      AND NOT EXISTS (
        SELECT 1 FROM "NetworkDeviceNamingRuleSite" nrs
        JOIN "NetworkDeviceNamingRule" nr ON nr."_id" = nrs."networkDeviceNamingRuleId"
          AND nr."projectId" = s."projectId" AND nr."deletedAt" IS NULL
        WHERE nrs."networkSiteId" = s."_id"
      )
      AND NOT EXISTS (
        SELECT 1 FROM "ScheduledMaintenanceNetworkSite" smns
        JOIN "ScheduledMaintenance" sm ON sm."_id" = smns."scheduledMaintenanceId"
          AND sm."projectId" = s."projectId" AND sm."deletedAt" IS NULL
          AND (sm."endsAt" IS NULL OR sm."endsAt" > now())
        WHERE smns."networkSiteId" = s."_id"
      )"#
    };
}

/// Lists all empty network sites in `projectId` sorted by `name ASC` (`#14160`).
const LIST_EMPTY_SITES: &str = concat!(
    r#"SELECT s."_id", s."name" FROM "NetworkSite" s
       WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#,
    site_not_in_use_clauses!(),
    r#" ORDER BY s."name" ASC, s."_id" ASC LIMIT 10000"#
);

/// Whether site `$1` of project `$2` is one nothing uses (`NetworkSiteUsage.findSitesInUse`):
/// none of the 7 tables above names it.
pub(crate) const SITE_IS_UNUSED: &str = concat!(
    r#"SELECT EXISTS (SELECT 1 FROM "NetworkSite" s
       WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    site_not_in_use_clauses!(),
    ")"
);

/// Soft-deletes empty network sites among `$1` in project `$2` (`#14160`).
const SOFT_DELETE_EMPTY_SITES: &str = concat!(
    r#"UPDATE "NetworkSite" s
       SET "deletedAt" = now(), "version" = s."version" + 1, "updatedAt" = now()
       WHERE s."_id" = ANY($1) AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    site_not_in_use_clauses!()
);

/// Deletes one network site that has no child sites (matching `NetworkSiteService`).
const DELETE_SITE: &str = r#"
    DELETE FROM "NetworkSite" s
    WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL
      AND NOT EXISTS (SELECT 1 FROM "NetworkSite" child WHERE child."parentSiteId" = s."_id")"#;

/// A discovered device, by the name Node's list shows short of what it is
/// classified as, and whether its node is hidden from the map.
const ENDPOINTS: &str = r#"
    SELECT e."_id", e."projectId",
      COALESCE(NULLIF(e."hostname", ''), NULLIF(e."ipAddress", ''), e."macAddress") AS "name",
      e."ipAddress",
      EXISTS (SELECT 1 FROM "NetworkTopologySuppression" s
        WHERE s."projectId" = e."projectId" AND s."nodeKey" = 'endpoint:' || e."_id"::text
          AND s."deletedAt" IS NULL) AS "isHidden"
    FROM "NetworkEndpoint" e
    WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
    ORDER BY e."lastSeenAt" DESC NULLS LAST, e."_id""#;

const IS_THE_PROJECTS_ENDPOINT: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkEndpoint"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// Node's `DiscoveredDevices.writeSuppressions`, for one endpoint.
const HIDE_ENDPOINT: &str = r#"
    INSERT INTO "NetworkTopologySuppression" ("_id", "createdAt", "updatedAt", "version",
      "projectId", "nodeKey", "nodeName", "reason", "createdByActorType")
    SELECT gen_random_uuid(), now(), now(), 1, $1, $2, $3, $4, $5
    WHERE NOT EXISTS (SELECT 1 FROM "NetworkTopologySuppression" s
      WHERE s."projectId" = $1 AND s."nodeKey" = $2 AND s."deletedAt" IS NULL)"#;

/// Node's `DiscoveredDevices.removeSuppressions`, for one endpoint.
const SHOW_ENDPOINT: &str =
    r#"DELETE FROM "NetworkTopologySuppression" WHERE "projectId" = $1 AND "nodeKey" = $2"#;

/// An import, and whether it gives monitors to devices the project has
/// already: with no scan, its results or hosts name such a device (Node's
/// `DiscoveryImportRunner.sourceOf`).
const IMPORTS: &str = r#"
    SELECT i."_id", i."projectId", i."networkDeviceDiscoveryScanId", i."status",
      i."progress", i."createdAt", i."retryOfImportId", i."resumeCount",
      (i."networkDeviceDiscoveryScanId" IS NULL AND (
        EXISTS (SELECT 1 FROM jsonb_array_elements(CASE jsonb_typeof(i."results")
            WHEN 'array' THEN i."results" ELSE '[]'::jsonb END) r
          WHERE jsonb_typeof(r -> 'ipAddress') = 'string' AND r ->> 'ipAddress' <> ''
            AND jsonb_typeof(r -> 'existingDeviceId') = 'string'
            AND r ->> 'existingDeviceId' <> '')
        OR EXISTS (SELECT 1 FROM jsonb_array_elements(CASE jsonb_typeof(i."hosts")
            WHEN 'array' THEN i."hosts" ELSE '[]'::jsonb END) h
          WHERE jsonb_typeof(h -> 'existingDevice' -> 'deviceId') = 'string'
            AND h -> 'existingDevice' ->> 'deviceId'
              ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$')))
        AS "isOfDevices"
    FROM "NetworkDeviceDiscoveryImport" i
    WHERE i."deletedAt" IS NULL"#;

/// An import as Node's runner makes one, with no hosts yet; an import
/// already there keeps its hosts, results and settings, and changes its
/// scan, status, resumeCount and count of devices created.
const UPSERT_IMPORT: &str = r#"
    INSERT INTO "NetworkDeviceDiscoveryImport" AS i ("_id", "projectId",
      "networkDeviceDiscoveryScanId", "status", "hosts", "results", "progress", "settings",
      "retryOfImportId", "resumeCount", "createdByActorType", "version", "createdAt", "updatedAt")
    VALUES ($1, $2, $3, $4, '[]'::jsonb, '[]'::jsonb, $5, $6, $7, $8, $9, 1, $10, now())
    ON CONFLICT ("_id") DO UPDATE SET
      "networkDeviceDiscoveryScanId" = EXCLUDED."networkDeviceDiscoveryScanId",
      "status" = EXCLUDED."status",
      "resumeCount" = EXCLUDED."resumeCount",
      "progress" = jsonb_set(CASE jsonb_typeof(i."progress") WHEN 'object' THEN i."progress"
        ELSE '{}'::jsonb END, '{devicesCreated}', EXCLUDED."progress" -> 'devicesCreated'),
      "version" = i."version" + 1, "updatedAt" = now()
    WHERE i."projectId" = EXCLUDED."projectId" AND i."deletedAt" IS NULL
      AND (i."networkDeviceDiscoveryScanId", i."status", i."resumeCount", i."progress" -> 'devicesCreated')
        IS DISTINCT FROM (EXCLUDED."networkDeviceDiscoveryScanId", EXCLUDED."status",
        EXCLUDED."resumeCount", EXCLUDED."progress" -> 'devicesCreated')"#;

const IS_THE_PROJECTS_IMPORT: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkDeviceDiscoveryImport"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// Each device holding a serial number, as the appliance it is.
const APPLIANCES: &str = r#"
    SELECT "_id", UPPER(TRIM("serialNumber")) AS "serial" FROM "NetworkDevice"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND TRIM(COALESCE("serialNumber", '')) <> ''
    ORDER BY UPPER(TRIM("serialNumber")), "_id""#;

/// Node's `NetworkControllerApplianceLink.serialNumberWrite` of a serial.
const LINK_APPLIANCE: &str = r#"
    UPDATE "NetworkDevice" SET "serialNumber" = $3, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
      AND "serialNumber" IS DISTINCT FROM $3"#;

/// The serial number cleared from the project's devices holding it, but
/// the one named.
const UNLINK_APPLIANCE: &str = r#"
    UPDATE "NetworkDevice" SET "serialNumber" = NULL, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND UPPER(TRIM("serialNumber")) = $2
      AND "_id" IS DISTINCT FROM $3"#;

const HOSTS: &str = r#"
    SELECT "_id", "projectId", "hostIdentifier" FROM "Host"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

const HOST_LOG_SESSION: &str = r#"
    SELECT s."_id", s."projectId", s."hostId", h."hostIdentifier",
      s."startedAt", COALESCE(s."endedAt", s."endsAt") AS "overAt", s."createdAt"
    FROM "HostLogSession" s
    LEFT JOIN "Host" h ON h."_id" = s."hostId" AND h."deletedAt" IS NULL
    WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#;

const NOTICE: &str = r#"
    SELECT "_id", "projectId", "openStackCloudId", "openStackProjectId", "isEnabled"
    FROM "OpenStackProjectNotice"
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

/// A notice turned on or off; a new version only when that changes it.
const TURN_NOTICE: &str = r#"
    UPDATE "OpenStackProjectNotice" SET "isEnabled" = $3,
      "version" = "version" + CASE WHEN "isEnabled" IS DISTINCT FROM $3 THEN 1 ELSE 0 END,
      "updatedAt" = CASE WHEN "isEnabled" IS DISTINCT FROM $3 THEN now() ELSE "updatedAt" END
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

const CONNECTION: &str = r#"
    SELECT "_id", "projectId", "provider", "config", "streamKeyHashes", "streamKeyCreatedAt",
           "streamState", "addedMetrics"
    FROM "CloudConnection"
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

const STREAM: &str = r#"
    UPDATE "CloudConnection" SET "streamKeyHashes" = $2, "streamKeyCreatedAt" = $3,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1
      AND ("streamKeyHashes", "streamKeyCreatedAt") IS DISTINCT FROM ($2::jsonb, $3)"#;

const STREAM_AZURE: &str = r#"
    UPDATE "CloudConnection" SET "streamState" = $2, "streamKeyCreatedAt" = $3,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1"#;

const STOP_STREAM: &str = r#"
    UPDATE "CloudConnection" SET "streamKeyHashes" = NULL, "streamKeyCreatedAt" = NULL,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1
      AND ("streamKeyHashes" IS NOT NULL OR "streamKeyCreatedAt" IS NOT NULL)"#;

/// A resource of the project, with the connection that reads it.
const RESOURCE_CONNECTION: &str = r#"
    SELECT c."_id", c."provider", c."addedMetrics",
      COALESCE(r."cloudResourceType", '') AS "resourceType"
    FROM "CloudResource" r
    JOIN "CloudConnection" c ON c."_id" = r."cloudConnectionId" AND c."deletedAt" IS NULL
    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#;

const ADDED_METRICS: &str = r#"
    UPDATE "CloudConnection" SET "addedMetrics" = $2, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "_id" = $1 AND "addedMetrics" IS DISTINCT FROM $2"#;

/// Whether `status` is up, down or neither, as Node keeps it.
fn reachable_of(status: &str) -> Option<bool> {
    match status {
        UP => Some(true),
        DOWN => Some(false),
        _ => None,
    }
}

fn status_of(reachable: Option<bool>) -> &'static str {
    match reachable {
        Some(true) => UP,
        Some(false) => DOWN,
        None => UNKNOWN,
    }
}

fn device_of(row: &PgRow) -> Result<NetworkDeviceRecord, sqlx::Error> {
    let serial_number: Option<String> = row
        .try_get::<Option<String>, _>("serialNumber")?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(NetworkDeviceRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        name: text(row, "name")?,
        ip_address: text(row, "hostname")?,
        site_id: uuid_text(row, "siteId")?,
        status: status_of(row.try_get("isReachable")?).to_string(),
        latency_ms: 0.0,
        neighbor_device_ids: row
            .try_get::<Vec<Uuid>, _>("neighborDeviceIds")?
            .iter()
            .map(Uuid::to_string)
            .collect(),
        serial_number,
    })
}

fn site_of(row: &PgRow) -> Result<NetworkSiteRecord, sqlx::Error> {
    let windows = row.try_get::<i64, _>("maintenanceWindows")?;
    Ok(NetworkSiteRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        name: text(row, "name")?,
        parent_site_id: uuid_text(row, "parentSiteId")?,
        latitude: row.try_get("latitude")?,
        longitude: row.try_get("longitude")?,
        active_maintenance_windows: u32::try_from(windows).unwrap_or(u32::MAX),
    })
}

fn endpoint_of(row: &PgRow) -> Result<NetworkDiscoveredDeviceRecord, sqlx::Error> {
    Ok(NetworkDiscoveredDeviceRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        scan_id: String::new(),
        hostname: text(row, "name")?,
        ip_address: text(row, "ipAddress")?,
        hidden_from_map: row.try_get("isHidden")?,
    })
}

fn import_of(row: &PgRow) -> Result<NetworkDiscoveryImportRecord, sqlx::Error> {
    let progress = row.try_get::<Value, _>("progress")?;
    let imported = progress
        .get("devicesCreated")
        .and_then(Value::as_u64)
        .map_or(0, |count| u32::try_from(count).unwrap_or(u32::MAX));
    let resume_count = row
        .try_get::<Option<i32>, _>("resumeCount")?
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    Ok(NetworkDiscoveryImportRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        scan_id: uuid_text(row, "networkDeviceDiscoveryScanId")?,
        is_of_devices: row.try_get("isOfDevices")?,
        status: text(row, "status")?,
        imported_count: imported,
        retry_count: resume_count,
        retry_of_import_id: uuid_text(row, "retryOfImportId")?,
        resume_count,
        created_at_ms: row
            .try_get::<DateTime<Utc>, _>("createdAt")?
            .timestamp_millis(),
    })
}

/// What an import Node's runner has not started reports, with `imported`
/// devices created.
fn progress_of(imported: u32) -> Value {
    json!({
        "hosts": 0,
        "hostsDone": 0,
        "devicesCreated": imported,
        "devicesAlreadyAdded": 0,
        "devicesFailed": 0,
        "devicesNotReached": 0,
        "monitorsRequested": 0,
        "monitorsCreated": 0,
        "monitorsAlreadyThere": 0,
        "monitorsFailed": 0,
        "monitorsSkipped": 0,
    })
}

/// An import's settings when nobody chose any (Node's
/// `DEFAULT_DISCOVERY_IMPORT_SETTINGS`).
fn default_import_settings() -> Value {
    json!({
        "pollingIntervalInMinutes": 5,
        "applyVendorTemplates": true,
        "alerting": "None",
    })
}

/// A serial number as Meraki prints one, as Node takes it
/// (`readApplianceSerial`): letters, digits and "-", in capitals.
fn serial_key(serial: &str) -> Result<String, DomainError> {
    let serial = serial.trim();
    let is_serial = !serial.is_empty()
        && serial.len() <= MAX_SERIAL_LENGTH
        && serial
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !is_serial {
        return Err(DomainError::BadData(NOT_A_SERIAL_MESSAGE.to_string()));
    }
    Ok(serial.to_ascii_uppercase())
}

fn host_of(row: &PgRow) -> Result<HostRecord, sqlx::Error> {
    Ok(HostRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        hostname: text(row, "hostIdentifier")?,
        cloud_resource_id: None,
        needs_attention: false,
        attention_reason: None,
    })
}

/// The hash of a connection's current stream key.
fn current_stream_key(hashes: Option<&Value>) -> Option<&str> {
    hashes?.get("current")?.get("hash")?.as_str()
}

/// Whether `hash` is a SHA-256 as Node keeps one (`isSha256Hex`).
fn is_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A connection's stream key hashes once `hash` is its key, made `now`: the
/// key it replaces works on for a day, and those replaced before it until
/// theirs end (Node's `rotateCloudStreamKeyHashes`).
fn rotated_stream_keys(hashes: Option<&Value>, hash: &str, now: DateTime<Utc>) -> Value {
    let replaced_until = (now + Duration::hours(REPLACED_STREAM_KEY_HOURS))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let replaced = current_stream_key(hashes)
        .filter(|current| is_sha256_hex(current))
        .map(|current| json!({ "hash": current, "expiresAt": replaced_until }));
    let still_working = hashes
        .and_then(|h| h.get("previous"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|previous| {
            let hash = previous.get("hash").and_then(Value::as_str);
            let until = previous
                .get("expiresAt")
                .and_then(Value::as_str)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
            hash.is_some_and(is_sha256_hex) && until.is_some_and(|until| until > now)
        })
        .cloned();
    let previous: Vec<Value> = replaced
        .into_iter()
        .chain(still_working)
        .take(MAX_REPLACED_STREAM_KEYS)
        .collect();
    let mut rotated = json!({
        "current": { "hash": hash, "createdAt": now.to_rfc3339_opts(SecondsFormat::Millis, true) },
    });
    if !previous.is_empty() {
        rotated["previous"] = Value::Array(previous);
    }
    if let Some(account) = hashes
        .and_then(|h| h.get("pushServiceAccount"))
        .and_then(Value::as_str)
        .filter(|account| !account.is_empty())
    {
        rotated["pushServiceAccount"] = json!(account);
    }
    rotated
}

/// The metrics a connection added, as Node reads `addedMetrics`: the list
/// it keeps, or one kept bare.
fn added_metrics(added: Option<&Value>) -> Vec<Value> {
    let list = added.and_then(|a| a.get("metrics")).or(added);
    list.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The name of a metric `addition` adds to `resource` alone; `None` for any
/// other addition.
fn added_to<'a>(addition: &'a Value, resource: &Uuid) -> Option<&'a str> {
    let scope = addition.get("scope").and_then(Value::as_str);
    let added_to = addition
        .get("cloudResourceId")
        .and_then(Value::as_str)
        .and_then(id_of);
    let name = addition.get("name").and_then(Value::as_str);
    (scope == Some(RESOURCE_SCOPE) && added_to.as_ref() == Some(resource))
        .then_some(name)
        .flatten()
        .filter(|name| !name.trim().is_empty())
}

/// The names of the metrics added to `resource` alone, each once.
fn metric_names(additions: &[Value], resource: &Uuid) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in additions.iter().filter_map(|a| added_to(a, resource)) {
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// Where a resource type's agent is kept.
#[derive(Clone, Copy)]
enum AgentTable {
    Kubernetes,
    Resource(&'static str),
}

impl AgentTable {
    /// The table of `resource_type`'s agents: a Kubernetes cluster's, or a
    /// resource type Node takes by its name or its agent's (Node's
    /// `parseAiResourceType`).
    fn of(resource_type: &str) -> Option<Self> {
        let folded = resource_type.trim().to_lowercase();
        if folded == KUBERNETES_CLUSTER {
            return Some(Self::Kubernetes);
        }
        let alias = folded.replace('_', "-");
        AI_RESOURCE_TYPES
            .iter()
            .find(|(name, agent)| name.to_lowercase() == folded || *agent == alias)
            .map(|(name, _)| *name)
            .or_else(|| {
                EXTRA_AGENT_ALIASES
                    .iter()
                    .find(|(extra, _)| *extra == alias)
                    .map(|(_, name)| *name)
            })
            .map(Self::Resource)
    }

    /// The table, what picks the agent of resource `$2` of project `$1`,
    /// and the columns and values an agent's row names its resource by.
    fn row(self) -> (&'static str, String, &'static str, String) {
        match self {
            Self::Kubernetes => (
                "KubernetesAiAgent",
                r#""kubernetesClusterId" = $2"#.to_string(),
                r#""kubernetesClusterId""#,
                "$2".to_string(),
            ),
            Self::Resource(name) => (
                "ResourceAiAgent",
                format!(r#""resourceId" = $2 AND "resourceType" = '{name}'"#),
                r#""resourceType", "resourceId""#,
                format!("'{name}', $2"),
            ),
        }
    }
}

/// Node's refusal of a resource type it does not know.
fn unknown_resource_type() -> DomainError {
    let names: Vec<&str> = AI_RESOURCE_TYPES.iter().map(|(name, _)| *name).collect();
    DomainError::BadData(format!(
        "resourceType is required and must be one of {}.",
        names.join(", ")
    ))
}

/// Extracts `(responseTimeInMs, isOnline, monitoredAt)` from the latest entry in
/// `MonitorProbe.lastMonitoringLog` JSONB (`#14156`).
fn extract_matrix_cell(last_log: Option<&Value>) -> (Option<f64>, Option<bool>, Option<String>) {
    let Some(map) = last_log.and_then(Value::as_object) else {
        return (None, None, None);
    };
    let mut best_ts = i64::MIN;
    let mut best_rt: Option<f64> = None;
    let mut best_online: Option<bool> = None;
    let mut best_at: Option<String> = None;
    for entry in map.values() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let at_str = obj.get("monitoredAt").and_then(Value::as_str);
        let ts = at_str
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(0);
        if ts >= best_ts {
            best_ts = ts;
            best_rt = obj
                .get("responseTimeInMs")
                .and_then(Value::as_f64)
                .or_else(|| {
                    obj.get("pingResponse")
                        .and_then(Value::as_object)
                        .and_then(|p| p.get("responseTimeInMs"))
                        .and_then(Value::as_f64)
                })
                .or_else(|| {
                    obj.get("websiteResponse")
                        .and_then(Value::as_object)
                        .and_then(|w| w.get("responseTimeInMs"))
                        .and_then(Value::as_f64)
                });
            best_online = obj.get("isOnline").and_then(Value::as_bool).or_else(|| {
                obj.get("pingResponse")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("isOnline"))
                    .and_then(Value::as_bool)
            });
            best_at = at_str.map(str::to_string);
        }
    }
    (best_rt, best_online, best_at)
}

/// The columns a host is linked by (Node's `CloudHostLinks` `HOST_SELECT`).
const HOST_LINK_COLUMNS: &str = r#""_id", COALESCE("name", "hostIdentifier", '')::text AS "name",
       COALESCE("hostIdentifier", '')::text AS "hostIdentifier",
       COALESCE("hostId", '')::text AS "hostId",
       COALESCE("cloudProvider", '')::text AS "cloudProvider",
       COALESCE("cloudAccountId", '')::text AS "cloudAccountId",
       COALESCE("cloudRegion", '')::text AS "cloudRegion",
       "kubernetesClusterId", COALESCE("isArchived", false) AS "isArchived""#;

/// The columns a cloud VM is linked by (`VM_SELECT`).
const VM_LINK_COLUMNS: &str = r#""_id", COALESCE("name", '')::text AS "name",
       COALESCE("cloudProvider", '')::text AS "cloudProvider",
       COALESCE("cloudAccountId", '')::text AS "cloudAccountId",
       COALESCE("cloudRegion", '')::text AS "cloudRegion",
       COALESCE("cloudResourceType", '')::text AS "cloudResourceType",
       COALESCE("providerResourceId", '')::text AS "providerResourceId",
       "telemetryAttributes", "cloudProperties", COALESCE("isArchived", false) AS "isArchived""#;

/// The hosts claiming an instance ID one read returns at most (`HOSTS_PER_READ`).
const HOSTS_PER_READ: i64 = 1000;

/// The VMs with one cloud ID a read returns at most: enough to tell one from two
/// (`CLAIMS_READ`).
const CLAIMS_READ: i64 = 3;

fn host_link_candidate(r: &PgRow) -> Result<HostCloudCandidate, sqlx::Error> {
    Ok(HostCloudCandidate {
        id: r.try_get::<Uuid, _>("_id")?.to_string(),
        name: text(r, "name")?,
        host_identifier: text(r, "hostIdentifier")?,
        host_id: text(r, "hostId")?,
        cloud_provider: text(r, "cloudProvider")?,
        cloud_account_id: text(r, "cloudAccountId")?,
        cloud_region: text(r, "cloudRegion")?,
        kubernetes_cluster_id: uuid_text(r, "kubernetesClusterId")?,
        is_archived: r.try_get("isArchived")?,
    })
}

fn vm_link_candidate(r: &PgRow) -> Result<CloudMachineCandidate, sqlx::Error> {
    Ok(CloudMachineCandidate {
        id: r.try_get::<Uuid, _>("_id")?.to_string(),
        name: text(r, "name")?,
        cloud_provider: text(r, "cloudProvider")?,
        cloud_account_id: text(r, "cloudAccountId")?,
        cloud_region: text(r, "cloudRegion")?,
        cloud_resource_type: text(r, "cloudResourceType")?,
        provider_resource_id: text(r, "providerResourceId")?,
        telemetry_attributes: r.try_get("telemetryAttributes")?,
        cloud_properties: r.try_get("cloudProperties")?,
        is_archived: r.try_get("isArchived")?,
    })
}

/// A host of the project, as the link reads it.
async fn load_host_link_candidate(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    host_id: Uuid,
) -> Result<Option<HostCloudCandidate>, DomainError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {HOST_LINK_COLUMNS} FROM "Host"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(host_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    row.as_ref()
        .map(host_link_candidate)
        .transpose()
        .map_err(failed)
}

/// The project's hosts whose `host.id` is this instance ID, read as OneUptime
/// (`readHostsByInstanceIds`).
async fn load_hosts_claiming(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    instance_id: &str,
) -> Result<Vec<HostCloudCandidate>, DomainError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {HOST_LINK_COLUMNS} FROM "Host"
           WHERE "projectId" = $1 AND LOWER("hostId") = $2 AND "deletedAt" IS NULL
           LIMIT $3"#
    )))
    .bind(project_id)
    .bind(instance_id.trim().to_lowercase())
    .bind(HOSTS_PER_READ)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    rows.iter()
        .map(host_link_candidate)
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// A cloud resource of the project, as the link reads it.
async fn load_vm_link_candidate(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    resource_id: Uuid,
) -> Result<Option<CloudMachineCandidate>, DomainError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {VM_LINK_COLUMNS} FROM "CloudResource"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    row.as_ref()
        .map(vm_link_candidate)
        .transpose()
        .map_err(failed)
}

/// The VMs of the project that could be the machine with this identity, read as OneUptime by
/// the ID their cloud gives them: an EC2 instance by its ARN, a Compute Engine instance by its
/// numeric ID, an Azure VM by its vmId (`readVmsOfIdentity`).
async fn load_vms_of_identity(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    identity: &CloudMachineIdentity,
) -> Result<Vec<CloudMachineCandidate>, DomainError> {
    let (condition, cloud_id) = match identity.provider {
        CloudHostProvider::Aws => (
            r#"LOWER("providerResourceId") = $3"#.to_string(),
            ec2_instance_arn(identity),
        ),
        CloudHostProvider::Gcp => (
            format!(r#""telemetryAttributes"->>'{GCE_INSTANCE_ID_ATTRIBUTE}' = $3"#),
            identity.instance_id.clone(),
        ),
        CloudHostProvider::Azure => (
            format!(r#"LOWER("cloudProperties"->>'{AZURE_VM_ID_PROPERTY}') = $3"#),
            identity.instance_id.clone(),
        ),
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {VM_LINK_COLUMNS} FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudResourceType" = $2 AND {condition}
             AND "deletedAt" IS NULL
           LIMIT $4"#
    )))
    .bind(project_id)
    .bind(identity.provider.vm_type())
    .bind(cloud_id)
    .bind(CLAIMS_READ)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    rows.iter()
        .map(vm_link_candidate)
        .collect::<Result<_, _>>()
        .map_err(failed)
}

fn collect_host_attention_reasons(row: &PgRow) -> Result<Vec<String>, sqlx::Error> {
    let mut reasons = Vec::new();
    let status: Option<String> = row.try_get("otelCollectorStatus")?;
    if status.as_deref() == Some("disconnected") {
        reasons.push("Collector disconnected".to_string());
    }
    let last_seen: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
    if last_seen.is_none() {
        reasons.push("Never seen".to_string());
    }
    if row
        .try_get::<Option<f64>, _>("latestDiskPercent")?
        .is_some_and(|v| v > 85.0)
    {
        reasons.push("High disk usage".to_string());
    }
    if row
        .try_get::<Option<f64>, _>("latestInodesPercent")?
        .is_some_and(|v| v > 85.0)
    {
        reasons.push("High inode usage".to_string());
    }
    if row
        .try_get::<Option<f64>, _>("latestMemoryPercent")?
        .is_some_and(|v| v > 90.0)
    {
        reasons.push("High memory usage".to_string());
    }
    if row
        .try_get::<Option<f64>, _>("latestSwapPercent")?
        .is_some_and(|v| v > 80.0)
    {
        reasons.push("High swap usage".to_string());
    }
    let load15: Option<f64> = row.try_get("latestLoadAverage15m")?;
    let cores: Option<i32> = row.try_get("cpuCores")?;
    if let (Some(l), Some(c)) = (load15, cores) {
        if c > 0 && l > f64::from(c) * 2.0 {
            reasons.push("High load average".to_string());
        }
    }
    if row
        .try_get::<Option<i32>, _>("failedSystemdUnitCount")?
        .is_some_and(|n| n > 0)
    {
        reasons.push("Failed systemd units".to_string());
    }
    let cfg_status: Option<String> = row.try_get("collectorConfigStatus")?;
    if cfg_status.as_deref() == Some("failed") {
        reasons.push("Collector config failed".to_string());
    }
    if row.try_get::<Option<bool>, _>("isCollectorHealthy")? == Some(false) {
        reasons.push("Collector unhealthy".to_string());
    }
    Ok(reasons)
}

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
            PgServiceConfig::default(),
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
            PgServiceConfig::default(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_type_is_taken_by_its_name_or_its_agents() {
        for (asked, table) in [
            ("kubernetes-cluster", "KubernetesAiAgent"),
            ("host", "Host"),
            (" AwsAccount ", "AwsAccount"),
            ("docker_swarm", "DockerSwarmCluster"),
            ("xen-orchestra", "XcpNgPool"),
        ] {
            let named = AgentTable::of(asked).map(|agents| match agents {
                AgentTable::Kubernetes => "KubernetesAiAgent",
                AgentTable::Resource(name) => name,
            });
            assert_eq!(named, Some(table), "{asked}");
        }
        assert!(AgentTable::of("mainframe").is_none());
    }

    #[test]
    fn a_new_stream_key_keeps_the_ones_it_replaces_working_for_a_day() {
        let now = DateTime::from_timestamp_millis(1_767_225_600_000).unwrap_or_default();
        let old = "a".repeat(64);
        let older = "b".repeat(64);
        let oldest = "c".repeat(64);
        let hashes = json!({
            "current": { "hash": old, "createdAt": "2025-12-30T00:00:00.000Z" },
            "previous": [
                { "hash": older, "expiresAt": "2026-01-01T12:00:00.000Z" },
                { "hash": oldest, "expiresAt": "2025-12-31T00:00:00.000Z" },
                { "hash": "not a hash", "expiresAt": "2026-01-01T12:00:00.000Z" },
                { "hash": "d".repeat(64), "expiresAt": "not a time" },
            ],
            "pushServiceAccount": "push@example.iam.gserviceaccount.com",
        });
        let new = "e".repeat(64);
        assert_eq!(
            rotated_stream_keys(Some(&hashes), &new, now),
            json!({
                "current": { "hash": new, "createdAt": "2026-01-01T00:00:00.000Z" },
                "previous": [
                    { "hash": old, "expiresAt": "2026-01-02T00:00:00.000Z" },
                    { "hash": older, "expiresAt": "2026-01-01T12:00:00.000Z" },
                ],
                "pushServiceAccount": "push@example.iam.gserviceaccount.com",
            })
        );
        assert_eq!(
            rotated_stream_keys(None, &new, now),
            json!({ "current": { "hash": new, "createdAt": "2026-01-01T00:00:00.000Z" } })
        );
    }
}
