use super::*;

/// A device that answered its last poll.
pub(super) const UP: &str = "Up";
/// A device that did not.
pub(super) const DOWN: &str = "Down";
/// A device not polled yet.
pub(super) const UNKNOWN: &str = "Unknown";

/// What a suppression hiding a discovered device says (Node's
/// `HIDDEN_FROM_LIST_REASON`).
pub(super) const HIDDEN_FROM_LIST_REASON: &str =
    "Hidden from the map on the Discovered Devices list.";

/// The most of a name a suppression's `nodeName` keeps.
pub(super) const MAX_NODE_NAME_LENGTH: usize = 100;

/// The longest serial number Node takes (`MAX_SERIAL_LENGTH`).
pub(super) const MAX_SERIAL_LENGTH: usize = 64;

/// What Node says of an appliance serial number it cannot take.
pub(super) const NOT_A_SERIAL_MESSAGE: &str = "deviceSerial is not a serial number";

/// The resource type whose agent is a Kubernetes cluster's.
pub(super) const KUBERNETES_CLUSTER: &str = "kubernetes-cluster";

/// Every other resource an AI agent is for (Node's `AiResourceType`), with
/// the name its agent calls it by (`agentAlias`).
pub(super) const AI_RESOURCE_TYPES: [(&str, &str); 13] = [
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
pub(super) const EXTRA_AGENT_ALIASES: [(&str, &str); 6] = [
    ("swarm", "DockerSwarmCluster"),
    ("vcenter", "VMwareVCenter"),
    ("db", "DatabaseServer"),
    ("google-cloud", "GoogleCloudProject"),
    ("xcpng", "XcpNgPool"),
    ("xen-orchestra", "XcpNgPool"),
];

/// An agent that registered and has not signed off.
pub(super) const CONNECTED: &str = "connected";
/// Any other.
pub(super) const DISCONNECTED: &str = "disconnected";

/// How long a replaced stream key keeps working, in hours (Node's
/// `CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS`).
pub(super) const REPLACED_STREAM_KEY_HOURS: i64 = 24;

/// The most replaced stream keys kept working
/// (`CLOUD_STREAM_MAX_PREVIOUS_KEYS`).
pub(super) const MAX_REPLACED_STREAM_KEYS: usize = 3;

/// A metric added to one resource (`CloudAddedMetricScope.Resource`).
pub(super) const RESOURCE_SCOPE: &str = "resource";

/// A device, with the devices its links run to, oldest link first.
pub(super) const DEVICES: &str = r#"
    SELECT d."_id", d."projectId", d."name", d."hostname", d."siteId", d."isReachable",
      d."serialNumber",
      ARRAY(SELECT l."toDeviceId" FROM "NetworkDeviceLink" l
        JOIN "NetworkDevice" n ON n."_id" = l."toDeviceId" AND n."deletedAt" IS NULL
        WHERE l."fromDeviceId" = d."_id" AND l."deletedAt" IS NULL
        ORDER BY l."createdAt", l."_id") AS "neighborDeviceIds"
    FROM "NetworkDevice" d
    WHERE d."projectId" = $1 AND d."deletedAt" IS NULL"#;

pub(super) const UPSERT_DEVICE: &str = r#"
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

pub(super) const IS_THE_PROJECTS_DEVICE: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkDevice"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// The links from a device to live devices it no longer names.
pub(super) const UNLINK_NEIGHBORS: &str = r#"
    DELETE FROM "NetworkDeviceLink" l
    WHERE l."fromDeviceId" = $1 AND l."deletedAt" IS NULL AND NOT (l."toDeviceId" = ANY($2))
      AND EXISTS (SELECT 1 FROM "NetworkDevice" n
        WHERE n."_id" = l."toDeviceId" AND n."deletedAt" IS NULL)"#;

/// A link from a device to each device of its project it names and has
/// none to yet, made in the order they are named.
pub(super) const LINK_NEIGHBORS: &str = r#"
    INSERT INTO "NetworkDeviceLink" ("_id", "projectId", "fromDeviceId", "toDeviceId",
      "createdByActorType", "version", "createdAt", "updatedAt")
    SELECT gen_random_uuid(), $2, $1, n."_id", $4, 1,
      now() + o."at" * interval '1 microsecond', now()
    FROM unnest($3::uuid[]) WITH ORDINALITY AS o("id", "at")
    JOIN "NetworkDevice" n ON n."_id" = o."id" AND n."projectId" = $2 AND n."deletedAt" IS NULL
    WHERE NOT EXISTS (SELECT 1 FROM "NetworkDeviceLink" l
      WHERE l."fromDeviceId" = $1 AND l."toDeviceId" = n."_id" AND l."deletedAt" IS NULL)"#;

/// A site, with the maintenance events naming it that are not over.
pub(super) const SITES: &str = r#"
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
pub(super) const LIST_EMPTY_SITES: &str = concat!(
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
pub(super) const SOFT_DELETE_EMPTY_SITES: &str = concat!(
    r#"UPDATE "NetworkSite" s
       SET "deletedAt" = now(), "version" = s."version" + 1, "updatedAt" = now()
       WHERE s."_id" = ANY($1) AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    site_not_in_use_clauses!()
);

/// Deletes one network site that has no child sites (matching `NetworkSiteService`).
pub(super) const DELETE_SITE: &str = r#"
    DELETE FROM "NetworkSite" s
    WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL
      AND NOT EXISTS (SELECT 1 FROM "NetworkSite" child WHERE child."parentSiteId" = s."_id")"#;

/// A discovered device, by the name Node's list shows short of what it is
/// classified as, and whether its node is hidden from the map.
pub(super) const ENDPOINTS: &str = r#"
    SELECT e."_id", e."projectId",
      COALESCE(NULLIF(e."hostname", ''), NULLIF(e."ipAddress", ''), e."macAddress") AS "name",
      e."ipAddress",
      EXISTS (SELECT 1 FROM "NetworkTopologySuppression" s
        WHERE s."projectId" = e."projectId" AND s."nodeKey" = 'endpoint:' || e."_id"::text
          AND s."deletedAt" IS NULL) AS "isHidden"
    FROM "NetworkEndpoint" e
    WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
    ORDER BY e."lastSeenAt" DESC NULLS LAST, e."_id""#;

pub(super) const IS_THE_PROJECTS_ENDPOINT: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkEndpoint"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// Node's `DiscoveredDevices.writeSuppressions`, for one endpoint.
pub(super) const HIDE_ENDPOINT: &str = r#"
    INSERT INTO "NetworkTopologySuppression" ("_id", "createdAt", "updatedAt", "version",
      "projectId", "nodeKey", "nodeName", "reason", "createdByActorType")
    SELECT gen_random_uuid(), now(), now(), 1, $1, $2, $3, $4, $5
    WHERE NOT EXISTS (SELECT 1 FROM "NetworkTopologySuppression" s
      WHERE s."projectId" = $1 AND s."nodeKey" = $2 AND s."deletedAt" IS NULL)"#;

/// Node's `DiscoveredDevices.removeSuppressions`, for one endpoint.
pub(super) const SHOW_ENDPOINT: &str =
    r#"DELETE FROM "NetworkTopologySuppression" WHERE "projectId" = $1 AND "nodeKey" = $2"#;

/// An import, and whether it gives monitors to devices the project has
/// already: with no scan, its results or hosts name such a device (Node's
/// `DiscoveryImportRunner.sourceOf`).
pub(super) const IMPORTS: &str = r#"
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
pub(super) const UPSERT_IMPORT: &str = r#"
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

pub(super) const IS_THE_PROJECTS_IMPORT: &str = r#"
    SELECT EXISTS (SELECT 1 FROM "NetworkDeviceDiscoveryImport"
      WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#;

/// Each device holding a serial number, as the appliance it is.
pub(super) const APPLIANCES: &str = r#"
    SELECT "_id", UPPER(TRIM("serialNumber")) AS "serial" FROM "NetworkDevice"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND TRIM(COALESCE("serialNumber", '')) <> ''
    ORDER BY UPPER(TRIM("serialNumber")), "_id""#;

/// Node's `NetworkControllerApplianceLink.serialNumberWrite` of a serial.
pub(super) const LINK_APPLIANCE: &str = r#"
    UPDATE "NetworkDevice" SET "serialNumber" = $3, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
      AND "serialNumber" IS DISTINCT FROM $3"#;

/// The serial number cleared from the project's devices holding it, but
/// the one named.
pub(super) const UNLINK_APPLIANCE: &str = r#"
    UPDATE "NetworkDevice" SET "serialNumber" = NULL, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND UPPER(TRIM("serialNumber")) = $2
      AND "_id" IS DISTINCT FROM $3"#;

pub(super) const HOSTS: &str = r#"
    SELECT "_id", "projectId", "hostIdentifier" FROM "Host"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

pub(super) const HOST_LOG_SESSION: &str = r#"
    SELECT s."_id", s."projectId", s."hostId", h."hostIdentifier",
      s."startedAt", COALESCE(s."endedAt", s."endsAt") AS "overAt", s."createdAt"
    FROM "HostLogSession" s
    LEFT JOIN "Host" h ON h."_id" = s."hostId" AND h."deletedAt" IS NULL
    WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#;

pub(super) const NOTICE: &str = r#"
    SELECT "_id", "projectId", "openStackCloudId", "openStackProjectId", "isEnabled"
    FROM "OpenStackProjectNotice"
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

/// A notice turned on or off; a new version only when that changes it.
pub(super) const TURN_NOTICE: &str = r#"
    UPDATE "OpenStackProjectNotice" SET "isEnabled" = $3,
      "version" = "version" + CASE WHEN "isEnabled" IS DISTINCT FROM $3 THEN 1 ELSE 0 END,
      "updatedAt" = CASE WHEN "isEnabled" IS DISTINCT FROM $3 THEN now() ELSE "updatedAt" END
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

pub(super) const CONNECTION: &str = r#"
    SELECT "_id", "projectId", "provider", "config", "streamKeyHashes", "streamKeyCreatedAt",
           "streamState", "addedMetrics"
    FROM "CloudConnection"
    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

pub(super) const STREAM: &str = r#"
    UPDATE "CloudConnection" SET "streamKeyHashes" = $2, "streamKeyCreatedAt" = $3,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1
      AND ("streamKeyHashes", "streamKeyCreatedAt") IS DISTINCT FROM ($2::jsonb, $3)"#;

pub(super) const STREAM_AZURE: &str = r#"
    UPDATE "CloudConnection" SET "streamState" = $2, "streamKeyCreatedAt" = $3,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1"#;

pub(super) const STOP_STREAM: &str = r#"
    UPDATE "CloudConnection" SET "streamKeyHashes" = NULL, "streamKeyCreatedAt" = NULL,
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1
      AND ("streamKeyHashes" IS NOT NULL OR "streamKeyCreatedAt" IS NOT NULL)"#;

/// A resource of the project, with the connection that reads it.
pub(super) const RESOURCE_CONNECTION: &str = r#"
    SELECT c."_id", c."provider", c."addedMetrics",
      COALESCE(r."cloudResourceType", '') AS "resourceType"
    FROM "CloudResource" r
    JOIN "CloudConnection" c ON c."_id" = r."cloudConnectionId" AND c."deletedAt" IS NULL
    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#;

pub(super) const ADDED_METRICS: &str = r#"
    UPDATE "CloudConnection" SET "addedMetrics" = $2, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "_id" = $1 AND "addedMetrics" IS DISTINCT FROM $2"#;

/// Whether `status` is up, down or neither, as Node keeps it.
pub(super) fn reachable_of(status: &str) -> Option<bool> {
    match status {
        UP => Some(true),
        DOWN => Some(false),
        _ => None,
    }
}

pub(super) fn status_of(reachable: Option<bool>) -> &'static str {
    match reachable {
        Some(true) => UP,
        Some(false) => DOWN,
        None => UNKNOWN,
    }
}

pub(super) fn device_of(row: &PgRow) -> Result<NetworkDeviceRecord, sqlx::Error> {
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

pub(super) fn site_of(row: &PgRow) -> Result<NetworkSiteRecord, sqlx::Error> {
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

pub(super) fn endpoint_of(row: &PgRow) -> Result<NetworkDiscoveredDeviceRecord, sqlx::Error> {
    Ok(NetworkDiscoveredDeviceRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        scan_id: String::new(),
        hostname: text(row, "name")?,
        ip_address: text(row, "ipAddress")?,
        hidden_from_map: row.try_get("isHidden")?,
    })
}

pub(super) fn import_of(row: &PgRow) -> Result<NetworkDiscoveryImportRecord, sqlx::Error> {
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
pub(super) fn progress_of(imported: u32) -> Value {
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
pub(super) fn default_import_settings() -> Value {
    json!({
        "pollingIntervalInMinutes": 5,
        "applyVendorTemplates": true,
        "alerting": "None",
    })
}

/// A serial number as Meraki prints one, as Node takes it
/// (`readApplianceSerial`): letters, digits and "-", in capitals.
pub(super) fn serial_key(serial: &str) -> Result<String, DomainError> {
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

pub(super) fn host_of(row: &PgRow) -> Result<HostRecord, sqlx::Error> {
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
pub(super) fn current_stream_key(hashes: Option<&Value>) -> Option<&str> {
    hashes?.get("current")?.get("hash")?.as_str()
}

/// Whether `hash` is a SHA-256 as Node keeps one (`isSha256Hex`).
pub(super) fn is_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A connection's stream key hashes once `hash` is its key, made `now`: the
/// key it replaces works on for a day, and those replaced before it until
/// theirs end (Node's `rotateCloudStreamKeyHashes`).
pub(super) fn rotated_stream_keys(hashes: Option<&Value>, hash: &str, now: DateTime<Utc>) -> Value {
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
pub(super) fn added_metrics(added: Option<&Value>) -> Vec<Value> {
    let list = added.and_then(|a| a.get("metrics")).or(added);
    list.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The name of a metric `addition` adds to `resource` alone; `None` for any
/// other addition.
pub(super) fn added_to<'a>(addition: &'a Value, resource: &Uuid) -> Option<&'a str> {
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
pub(super) fn metric_names(additions: &[Value], resource: &Uuid) -> Vec<String> {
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
pub(super) enum AgentTable {
    Kubernetes,
    Resource(&'static str),
}

impl AgentTable {
    /// The table of `resource_type`'s agents: a Kubernetes cluster's, or a
    /// resource type Node takes by its name or its agent's (Node's
    /// `parseAiResourceType`).
    pub(super) fn of(resource_type: &str) -> Option<Self> {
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
    pub(super) fn row(self) -> (&'static str, String, &'static str, String) {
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
pub(super) fn unknown_resource_type() -> DomainError {
    let names: Vec<&str> = AI_RESOURCE_TYPES.iter().map(|(name, _)| *name).collect();
    DomainError::BadData(format!(
        "resourceType is required and must be one of {}.",
        names.join(", ")
    ))
}

/// Extracts `(responseTimeInMs, isOnline, monitoredAt)` from the latest entry in
/// `MonitorProbe.lastMonitoringLog` JSONB (`#14156`).
pub(super) fn extract_matrix_cell(
    last_log: Option<&Value>,
) -> (Option<f64>, Option<bool>, Option<String>) {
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
pub(super) const HOST_LINK_COLUMNS: &str = r#""_id", COALESCE("name", "hostIdentifier", '')::text AS "name",
       COALESCE("hostIdentifier", '')::text AS "hostIdentifier",
       COALESCE("hostId", '')::text AS "hostId",
       COALESCE("cloudProvider", '')::text AS "cloudProvider",
       COALESCE("cloudAccountId", '')::text AS "cloudAccountId",
       COALESCE("cloudRegion", '')::text AS "cloudRegion",
       "kubernetesClusterId", COALESCE("isArchived", false) AS "isArchived""#;

/// The columns a cloud VM is linked by (`VM_SELECT`).
pub(super) const VM_LINK_COLUMNS: &str = r#""_id", COALESCE("name", '')::text AS "name",
       COALESCE("cloudProvider", '')::text AS "cloudProvider",
       COALESCE("cloudAccountId", '')::text AS "cloudAccountId",
       COALESCE("cloudRegion", '')::text AS "cloudRegion",
       COALESCE("cloudResourceType", '')::text AS "cloudResourceType",
       COALESCE("providerResourceId", '')::text AS "providerResourceId",
       "telemetryAttributes", "cloudProperties", COALESCE("isArchived", false) AS "isArchived""#;

/// The hosts claiming an instance ID one read returns at most (`HOSTS_PER_READ`).
pub(super) const HOSTS_PER_READ: i64 = 1000;

/// The VMs with one cloud ID a read returns at most: enough to tell one from two
/// (`CLAIMS_READ`).
pub(super) const CLAIMS_READ: i64 = 3;

pub(super) fn host_link_candidate(r: &PgRow) -> Result<HostCloudCandidate, sqlx::Error> {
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

pub(super) fn vm_link_candidate(r: &PgRow) -> Result<CloudMachineCandidate, sqlx::Error> {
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
pub(super) async fn load_host_link_candidate(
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
pub(super) async fn load_hosts_claiming(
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
pub(super) async fn load_vm_link_candidate(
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
pub(super) async fn load_vms_of_identity(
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

pub(super) fn collect_host_attention_reasons(row: &PgRow) -> Result<Vec<String>, sqlx::Error> {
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn pg_store_network_queries_probe_metrics_and_host_attention_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. extract_probe_metrics: pingResponse, websiteResponse, direct fields, non-object entry
        let summary = json!({
            "non_obj": "skip",
            "p1": {
                "monitoredAt": "2026-12-18T10:00:00Z",
                "pingResponse": { "responseTimeInMs": 12.5, "isOnline": true }
            },
            "p2": {
                "monitoredAt": "2026-12-18T10:05:00Z",
                "websiteResponse": { "responseTimeInMs": 45.0 },
                "isOnline": false
            }
        });
        let (rt, online, at) = extract_matrix_cell(Some(&summary));
        assert_eq!(rt, Some(45.0));
        assert_eq!(online, Some(false));
        assert_eq!(at.as_deref(), Some("2026-12-18T10:05:00Z"));
        let ping_only = json!({
            "p1": {
                "monitoredAt": "2026-12-18T10:00:00Z",
                "pingResponse": { "responseTimeInMs": 8.0, "isOnline": true }
            }
        });
        assert_eq!(
            extract_matrix_cell(Some(&ping_only)),
            (Some(8.0), Some(true), Some("2026-12-18T10:00:00Z".into()))
        );

        // 2. Real PG: collect_host_attention_reasons hitting all 10 conditions + host/vm link loaders
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let host_id = Uuid::new_v4();
        let vm_aws = Uuid::new_v4();
        let vm_gcp = Uuid::new_v4();
        let vm_az = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'NetQ', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("nq-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Host" (
                   "_id", "projectId", "name", "slug", "hostIdentifier", "hostId",
                   "otelCollectorStatus", "lastSeenAt", "latestDiskPercent", "latestInodesPercent",
                   "latestMemoryPercent", "latestSwapPercent", "latestLoadAverage15m", "cpuCores",
                   "failedSystemdUnitCount", "collectorConfigStatus", "isCollectorHealthy",
                   "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'sick-host', $3, 'sick-id', 'i-sick',
                   'disconnected', NULL, 91.0, 92.0, 95.0, 88.0, 10.0, 2, 3, 'failed', FALSE,
                   NOW(), NOW(), 1
               )"#,
        )
        .bind(host_id)
        .bind(pid)
        .bind(format!("sh-{}", host_id.simple()))
        .execute(&pool)
        .await?;

        let row = sqlx::query(
            r#"SELECT "otelCollectorStatus", "lastSeenAt",
                      "latestDiskPercent"::float8, "latestInodesPercent"::float8,
                      "latestMemoryPercent"::float8, "latestSwapPercent"::float8,
                      "latestLoadAverage15m"::float8, "cpuCores",
                      "failedSystemdUnitCount", "collectorConfigStatus", "isCollectorHealthy"
               FROM "Host" WHERE "_id" = $1"#,
        )
        .bind(host_id)
        .fetch_one(&pool)
        .await?;
        let reasons = collect_host_attention_reasons(&row)?;
        assert_eq!(reasons.len(), 10);

        assert!(load_host_link_candidate(&pool, pid, host_id)
            .await?
            .is_some());
        assert_eq!(load_hosts_claiming(&pool, pid, "i-sick").await?.len(), 1);

        // CloudResource rows for AWS, GCP, and Azure VMs
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId",
                   "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
                   "telemetryAttributes", "cloudProperties", "createdAt", "updatedAt", "version"
               ) VALUES
                 ($1, $4, 'ec2-1', 'ec2-1', 'arn:aws:ec2:us-east-1:111122223333:instance/i-sick',
                  'arn:aws:ec2:us-east-1:111122223333:instance/i-sick', 'aws', 'AWS::EC2::Instance',
                  '111122223333', 'us-east-1', '{}'::jsonb, '{}'::jsonb, NOW(), NOW(), 1),
                 ($2, $4, 'gce-1', 'gce-1', 'gce-1', 'projects/p/zones/z/instances/gce-1',
                  'gcp', 'gce_instance', 'p', 'us-central1',
                  '{"resource.instance_id":"99999"}'::jsonb, '{}'::jsonb, NOW(), NOW(), 1),
                 ($3, $4, 'az-1', 'az-1', 'az-1', '/subscriptions/s/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1',
                  'azure', 'Microsoft.Compute/virtualMachines', 's', 'eastus',
                  '{}'::jsonb, '{"vmId":"vm-guid-1"}'::jsonb, NOW(), NOW(), 1)"#,
        )
        .bind(vm_aws)
        .bind(vm_gcp)
        .bind(vm_az)
        .bind(pid)
        .execute(&pool)
        .await?;

        assert!(load_vm_link_candidate(&pool, pid, vm_aws).await?.is_some());
        assert_eq!(
            load_vms_of_identity(
                &pool,
                pid,
                &CloudMachineIdentity {
                    provider: CloudHostProvider::Aws,
                    account_id: "111122223333".into(),
                    region: "us-east-1".into(),
                    instance_id: "i-sick".into(),
                }
            )
            .await?
            .len(),
            1
        );
        assert_eq!(
            load_vms_of_identity(
                &pool,
                pid,
                &CloudMachineIdentity {
                    provider: CloudHostProvider::Gcp,
                    account_id: "p".into(),
                    region: "us-central1".into(),
                    instance_id: "99999".into(),
                }
            )
            .await?
            .len(),
            1
        );
        assert_eq!(
            load_vms_of_identity(
                &pool,
                pid,
                &CloudMachineIdentity {
                    provider: CloudHostProvider::Azure,
                    account_id: "s".into(),
                    region: "eastus".into(),
                    instance_id: "vm-guid-1".into(),
                }
            )
            .await?
            .len(),
            1
        );
        Ok(())
    }
}
