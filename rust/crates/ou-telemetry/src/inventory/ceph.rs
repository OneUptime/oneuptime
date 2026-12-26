//! What a Ceph cluster holds (`CephResource`): its daemons and pools, read from the
//! Prometheus manager module's series as Node's ingest read them
//! (`bufferCephSnapshotMetric`, `CephResourceService.bulkUpsert` and
//! `bulkUpdateLatestMetrics`), and what the snapshot says of the cluster itself
//! (`deriveCephClusterSnapshotExtras`).

use super::container_host::{parse_id, InventoryWriteError};
use super::heartbeat::{self, count_value, Extras, MetadataValue, CEPH_CLUSTER};
use super::snapshot::{int4, int8, keep_first, keep_newest, numeric, Reading};
use super::snapshot_throttle::{compute_fingerprint, SnapshotThrottle};
use super::{short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::math_round;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;

/// `CEPH_SNAPSHOT_METRIC_NAMES`.
pub fn is_snapshot_metric(name: &str) -> bool {
    matches!(
        name,
        "ceph_health_status"
            | "ceph_cluster_total_bytes"
            | "ceph_cluster_total_used_bytes"
            | "ceph_mon_quorum_status"
            | "ceph_mon_metadata"
            | "ceph_osd_up"
            | "ceph_osd_in"
            | "ceph_osd_metadata"
            | "ceph_mgr_metadata"
            | "ceph_mds_metadata"
            | "ceph_rgw_metadata"
            | "ceph_osd_stat_bytes"
            | "ceph_osd_stat_bytes_used"
            | "ceph_osd_apply_latency_ms"
            | "ceph_osd_commit_latency_ms"
            | "ceph_osd_numpg"
            | "ceph_pool_metadata"
            | "ceph_pool_stored"
            | "ceph_pool_max_avail"
            | "ceph_pool_objects"
            | "ceph_pool_rd"
            | "ceph_pool_wr"
    )
}

/// One daemon or pool as a request's readings say it (`CephResourceBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct CephEntry {
    /// `Osd`, `Mon`, `Mgr`, `Mds`, `Rgw` or `Pool`.
    pub kind: &'static str,
    /// The daemon (`osd.3`), or the pool's id.
    pub external_id: String,
    /// `name`: a pool's.
    pub name: Option<String>,
    /// `hostname`.
    pub hostname: Option<String>,
    /// `daemonVersion`.
    pub daemon_version: Option<String>,
    /// `deviceClass`.
    pub device_class: Option<String>,
    /// `isUp`.
    pub is_up: Option<bool>,
    /// `isIn`.
    pub is_in: Option<bool>,
    /// `inQuorum`.
    pub in_quorum: Option<bool>,
    /// `statBytes`.
    pub stat_bytes: Option<f64>,
    /// `statBytesUsed`.
    pub stat_bytes_used: Option<f64>,
    /// `applyLatencyMs`.
    pub apply_latency_ms: Option<f64>,
    /// `commitLatencyMs`.
    pub commit_latency_ms: Option<f64>,
    /// `pgCount`.
    pub pg_count: Option<f64>,
    /// `storedBytes`.
    pub stored_bytes: Option<f64>,
    /// `maxAvailBytes`.
    pub max_avail_bytes: Option<f64>,
    /// `objects`.
    pub objects: Option<f64>,
    /// `readOpsCounter`.
    pub read_ops_counter: Option<f64>,
    /// `writeOpsCounter`.
    pub write_ops_counter: Option<f64>,
    /// The latest of its readings.
    pub observed_at: DateTime<Utc>,
}

impl CephEntry {
    fn empty(kind: &'static str, external_id: &str, observed_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            external_id: external_id.to_string(),
            name: None,
            hostname: None,
            daemon_version: None,
            device_class: None,
            is_up: None,
            is_in: None,
            in_quorum: None,
            stat_bytes: None,
            stat_bytes_used: None,
            apply_latency_ms: None,
            commit_latency_ms: None,
            pg_count: None,
            stored_bytes: None,
            max_avail_bytes: None,
            objects: None,
            read_ops_counter: None,
            write_ops_counter: None,
            observed_at,
        }
    }
}

/// What a request says of one Ceph cluster: its daemons and pools, and the cluster's own
/// readings (`CephClusterSnapshotBufferEntry`).
#[derive(Debug, Clone, Default)]
pub struct CephSnapshot {
    /// By `<kind>|<externalId>`.
    entries: BTreeMap<String, CephEntry>,
    saw_mon_metadata: bool,
    saw_osd_metadata: bool,
    saw_osd_up: bool,
    saw_osd_in: bool,
    saw_pool_metadata: bool,
    health_status: Option<f64>,
    total_bytes: Option<f64>,
    total_used_bytes: Option<f64>,
    /// The monitors' versions and how many run each, in the order they were first read.
    ceph_version_counts: Vec<(String, usize)>,
}

impl CephSnapshot {
    /// `bufferCephSnapshotMetric`: one reading of the cluster's snapshot.
    pub fn observe(&mut self, reading: &Reading<'_>) {
        match reading.metric {
            "ceph_health_status" => {
                self.health_status = Some(reading.whole());
                return;
            }
            "ceph_cluster_total_bytes" => {
                self.total_bytes = Some(reading.value.max(0.0));
                return;
            }
            "ceph_cluster_total_used_bytes" => {
                self.total_used_bytes = Some(reading.value.max(0.0));
                return;
            }
            _ => {}
        }
        let entry = if reading.metric.starts_with("ceph_pool_") {
            self.pool_entry(reading)
        } else {
            self.daemon_entry(reading)
        };
        if let Some(entry) = entry {
            self.fold(entry);
        }
    }

    fn pool_entry(&mut self, reading: &Reading<'_>) -> Option<CephEntry> {
        let mut entry = CephEntry::empty("Pool", reading.label("pool_id")?, reading.observed_at);
        match reading.metric {
            "ceph_pool_metadata" => {
                entry.name = reading.label("name").map(str::to_string);
                self.saw_pool_metadata = true;
            }
            "ceph_pool_stored" => entry.stored_bytes = Some(reading.whole()),
            "ceph_pool_max_avail" => entry.max_avail_bytes = Some(reading.whole()),
            "ceph_pool_objects" => entry.objects = Some(reading.whole()),
            "ceph_pool_rd" => entry.read_ops_counter = Some(reading.whole()),
            "ceph_pool_wr" => entry.write_ops_counter = Some(reading.whole()),
            _ => return None,
        }
        Some(entry)
    }

    fn daemon_entry(&mut self, reading: &Reading<'_>) -> Option<CephEntry> {
        let daemon = reading.label("ceph_daemon")?;
        let kind = match daemon.split_once('.').map(|(prefix, _)| prefix) {
            Some("osd") => "Osd",
            Some("mon") => "Mon",
            Some("mgr") => "Mgr",
            Some("mds") => "Mds",
            Some("rgw") => "Rgw",
            _ => return None,
        };
        let mut entry = CephEntry::empty(kind, daemon, reading.observed_at);
        let text = |key: &str| reading.label(key).map(str::to_string);
        match reading.metric {
            "ceph_mon_quorum_status" => entry.in_quorum = Some(reading.is_on()),
            "ceph_mon_metadata" => {
                entry.hostname = text("hostname");
                entry.daemon_version = text("ceph_version");
                self.saw_mon_metadata = true;
                if let Some(version) = &entry.daemon_version {
                    match self
                        .ceph_version_counts
                        .iter_mut()
                        .find(|(counted, _)| counted == version)
                    {
                        Some((_, count)) => *count += 1,
                        None => self.ceph_version_counts.push((version.clone(), 1)),
                    }
                }
            }
            "ceph_osd_up" => {
                entry.is_up = Some(reading.is_on());
                self.saw_osd_up = true;
            }
            "ceph_osd_in" => {
                entry.is_in = Some(reading.is_on());
                self.saw_osd_in = true;
            }
            "ceph_osd_metadata" => {
                entry.hostname = text("hostname");
                entry.device_class = text("device_class");
                entry.daemon_version = text("ceph_version");
                self.saw_osd_metadata = true;
            }
            "ceph_mgr_metadata" | "ceph_mds_metadata" | "ceph_rgw_metadata" => {
                entry.hostname = text("hostname");
                entry.daemon_version = text("ceph_version");
            }
            "ceph_osd_stat_bytes" => entry.stat_bytes = Some(reading.whole()),
            "ceph_osd_stat_bytes_used" => entry.stat_bytes_used = Some(reading.whole()),
            "ceph_osd_apply_latency_ms" => entry.apply_latency_ms = Some(reading.value.max(0.0)),
            "ceph_osd_commit_latency_ms" => {
                entry.commit_latency_ms = Some(reading.value.max(0.0));
            }
            "ceph_osd_numpg" => entry.pg_count = Some(reading.whole()),
            _ => return None,
        }
        Some(entry)
    }

    /// `foldCephResourceSnapshot`.
    fn fold(&mut self, patch: CephEntry) {
        let key = format!("{}|{}", patch.kind, patch.external_id);
        let Some(existing) = self.entries.get_mut(&key) else {
            self.entries.insert(key, patch);
            return;
        };
        let newer = patch.observed_at >= existing.observed_at;
        keep_first!(
            existing,
            patch,
            name,
            hostname,
            daemon_version,
            device_class
        );
        keep_newest!(
            existing,
            patch,
            newer,
            is_up,
            is_in,
            in_quorum,
            stat_bytes,
            stat_bytes_used,
            apply_latency_ms,
            commit_latency_ms,
            pg_count,
            stored_bytes,
            max_avail_bytes,
            objects,
            read_ops_counter,
            write_ops_counter,
        );
        existing.observed_at = existing.observed_at.max(patch.observed_at);
    }

    /// `deriveCephClusterSnapshotExtras`: what the batch says of the cluster. A count is
    /// said only when the batch carried that family's identity.
    pub fn extras(&self) -> Extras {
        let count = |is: &dyn Fn(&CephEntry) -> bool| {
            count_value(self.entries.values().filter(|entry| is(entry)).count())
        };
        let counted = |saw: bool, is: &dyn Fn(&CephEntry) -> bool| saw.then(|| count(is));
        let capacity = match (self.total_bytes, self.total_used_bytes) {
            (Some(total), Some(used)) if total > 0.0 => {
                Some(math_round((used / total) * 10000.0) / 100.0)
            }
            _ => None,
        };
        // The version most monitors run; the first read wins a tie.
        let mut modal: Option<(&str, usize)> = None;
        for (version, count) in &self.ceph_version_counts {
            if modal.is_none_or(|(_, most)| *count > most) {
                modal = Some((version, *count));
            }
        }
        vec![
            (
                "cephVersion",
                modal.map(|(version, _)| MetadataValue::Text(version.to_string())),
            ),
            ("fsid", None),
            ("agentVersion", None),
            (
                "monCount",
                counted(self.saw_mon_metadata, &|entry| entry.kind == "Mon"),
            ),
            (
                "osdCount",
                counted(self.saw_osd_metadata, &|entry| entry.kind == "Osd"),
            ),
            (
                "osdUpCount",
                counted(self.saw_osd_up, &|entry| {
                    entry.kind == "Osd" && entry.is_up == Some(true)
                }),
            ),
            (
                "osdInCount",
                counted(self.saw_osd_in, &|entry| {
                    entry.kind == "Osd" && entry.is_in == Some(true)
                }),
            ),
            (
                "poolCount",
                counted(self.saw_pool_metadata, &|entry| entry.kind == "Pool"),
            ),
            (
                "healthStatus",
                int4(self.health_status).map(MetadataValue::Integer),
            ),
            ("capacityUsedPercent", capacity.map(MetadataValue::Number)),
        ]
    }
}

/// What a request says of the Ceph clusters, by cluster row id.
#[derive(Debug, Default)]
pub struct CephInventory {
    /// By cluster.
    pub clusters: BTreeMap<String, CephSnapshot>,
}

impl CephInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }

    /// `flushCephSnapshotBuffers`. Never fails: a failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        let throttle = SnapshotThrottle::global();
        for (cluster_id, snapshot) in self.clusters {
            let extras = snapshot.extras();
            let selection = throttle
                .filter_due(
                    "ceph-resource",
                    snapshot.entries.into_values().collect(),
                    |entry: &CephEntry| {
                        format!("{cluster_id}:{}:{}", entry.kind, entry.external_id)
                    },
                    |entry: &CephEntry| {
                        compute_fingerprint(&[
                            entry.name.as_deref().into(),
                            entry.hostname.as_deref().into(),
                            entry.daemon_version.as_deref().into(),
                            entry.device_class.as_deref().into(),
                            entry.is_up.into(),
                            entry.is_in.into(),
                            entry.in_quorum.into(),
                        ])
                    },
                )
                .await;
            if !selection.due.is_empty() {
                match write_entries(pool, project_id, &cluster_id, &selection.due).await {
                    Ok(()) => selection.commit(),
                    Err(err) => {
                        selection.release().await;
                        tracing::warn!(
                            "Ceph snapshot writeback (inventory) failed for cluster {cluster_id}: {err}"
                        );
                    }
                }
            }
            if extras.iter().any(|(_, value)| value.is_some()) {
                heartbeat::write_extras(pool, &CEPH_CLUSTER, &cluster_id, &extras).await;
            }
        }
    }
}

/// `CephResourceService.bulkUpsert` and then `bulkUpdateLatestMetrics`: each row with its
/// identity and state, and its latest readings.
pub async fn write_entries(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    entries: &[CephEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "CephResource" (
              "projectId", "cephClusterId", "kind", "externalId",
              "name", "hostname", "daemonVersion", "deviceClass",
              "isUp", "isIn", "inQuorum", "lastSeenAt", "version", "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, entry| {
            row.push_bind(project)
                .push_bind(cluster)
                .push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(entry.name.as_deref().map(short_text))
                .push_bind(entry.hostname.as_deref().map(short_text))
                .push_bind(entry.daemon_version.as_deref().map(short_text))
                .push_bind(entry.device_class.as_deref().map(short_text))
                .push_bind(entry.is_up)
                .push_bind(entry.is_in)
                .push_bind(entry.in_quorum)
                .push_bind(entry.observed_at)
                .push_bind(0_i32)
                .push("'System'");
        });
        query.push(
            r#" ON CONFLICT ("projectId", "cephClusterId", "kind", "externalId") DO UPDATE SET
              "name" = COALESCE(EXCLUDED."name", "CephResource"."name"),
              "hostname" = COALESCE(EXCLUDED."hostname", "CephResource"."hostname"),
              "daemonVersion" = COALESCE(EXCLUDED."daemonVersion", "CephResource"."daemonVersion"),
              "deviceClass" = COALESCE(EXCLUDED."deviceClass", "CephResource"."deviceClass"),
              "isUp" = COALESCE(EXCLUDED."isUp", "CephResource"."isUp"),
              "isIn" = COALESCE(EXCLUDED."isIn", "CephResource"."isIn"),
              "inQuorum" = COALESCE(EXCLUDED."inQuorum", "CephResource"."inQuorum"),
              "lastSeenAt" = EXCLUDED."lastSeenAt",
              "updatedAt" = now()
            WHERE EXCLUDED."lastSeenAt" >= "CephResource"."lastSeenAt""#,
        );
        query.build().execute(pool).await?;
    }
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "CephResource" AS c SET
              "statBytes" = COALESCE(v."statBytes", c."statBytes"),
              "statBytesUsed" = COALESCE(v."statBytesUsed", c."statBytesUsed"),
              "applyLatencyMs" = COALESCE(v."applyLatencyMs", c."applyLatencyMs"),
              "commitLatencyMs" = COALESCE(v."commitLatencyMs", c."commitLatencyMs"),
              "pgCount" = COALESCE(v."pgCount", c."pgCount"),
              "storedBytes" = COALESCE(v."storedBytes", c."storedBytes"),
              "maxAvailBytes" = COALESCE(v."maxAvailBytes", c."maxAvailBytes"),
              "objects" = COALESCE(v."objects", c."objects"),
              "readOpsCounter" = COALESCE(v."readOpsCounter", c."readOpsCounter"),
              "writeOpsCounter" = COALESCE(v."writeOpsCounter", c."writeOpsCounter"),
              "metricsUpdatedAt" = v."observedAt",
              "updatedAt" = now()
            FROM ("#,
        );
        query.push_values(chunk, |mut row, entry| {
            row.push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(int8(entry.stat_bytes))
                .push_bind(int8(entry.stat_bytes_used))
                .push_bind(numeric(entry.apply_latency_ms))
                .push_unseparated("::numeric")
                .push_bind(numeric(entry.commit_latency_ms))
                .push_unseparated("::numeric")
                .push_bind(int4(entry.pg_count))
                .push_bind(int8(entry.stored_bytes))
                .push_bind(int8(entry.max_avail_bytes))
                .push_bind(int8(entry.objects))
                .push_bind(int8(entry.read_ops_counter))
                .push_bind(int8(entry.write_ops_counter))
                .push_bind(entry.observed_at);
        });
        query
            .push(
                r#") AS v("kind", "externalId", "statBytes", "statBytesUsed", "applyLatencyMs",
                "commitLatencyMs", "pgCount", "storedBytes", "maxAvailBytes", "objects",
                "readOpsCounter", "writeOpsCounter", "observedAt")
              WHERE c."projectId" = "#,
            )
            .push_bind(project)
            .push(r#" AND c."cephClusterId" = "#)
            .push_bind(cluster)
            .push(
                r#" AND c."kind" = v."kind" AND c."externalId" = v."externalId"
                AND (c."metricsUpdatedAt" IS NULL OR v."observedAt" >= c."metricsUpdatedAt")"#,
            );
        query.build().execute(pool).await?;
    }
    Ok(())
}
