//! `DatabaseServer:DiscoverContainerDatabases` (Node's `DiscoverContainerDatabases.ts`): every
//! five minutes the inventory the Kubernetes, Docker and Podman agents report becomes the
//! databases it runs.
//!
//! - Per connected Kubernetes cluster, the pods that could be a database (a container runs a
//!   database image, or their labels carry an operator's or a chart's key) are read with their
//!   spec projected in PostgreSQL (no `env`, no argument values), classified, folded into one
//!   entry per database workload and written by workload identity
//!   ([`DatabaseServerWrites::upsert_workload_database`]), with the workload's Service DNS names
//!   as its endpoints and its pods (and Deployments) as its members.
//! - Per connected Docker or Podman host, its running containers are classified by image and
//!   folded by Swarm or Compose service (else kept per container), their ids its members.
//!
//! A member counts only when its row was refreshed with the rest of its parent's inventory; a
//! host whose inventory stalled is left alone; a row is made only for a workload with a member
//! that has lived ten minutes, and only within its project's auto-create budget; a workload a
//! fully read parent no longer runs has its instance count set to 0. Every connected parent of
//! every project is visited round-robin from a cursor in the shared cache, under a four-minute
//! budget and the run's deadline; one parent failing never costs another its run, and the run
//! ends failed, naming how many failed, once the others were worked on.

mod projection;
mod runner;
#[cfg(test)]
mod tests;

pub use projection::*;
pub use runner::workload_settings;
use runner::*;

pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_databases::container_classifier::{
    attach_pooler_services, classify_container, classify_image, classify_kubernetes_pod,
    classify_kubernetes_pooler_pod, database_workload_name_label_values,
    group_kubernetes_database_candidates, pick_most_specific_database_system,
    ContainerWorkloadKind, ImageClassification, KubernetesDatabaseCandidate,
    KubernetesDatabaseGroup, KubernetesPoolerService, DATABASE_OPERATOR_LABEL_KEYS,
};
pub(super) use ou_databases::container_command::{
    container_command_known_words, container_command_projection_sql,
};
pub(super) use ou_databases::endpoint::{
    kubernetes_aliases, server_display_name, workload_identifier, KubernetesNames, Named, Workload,
};
pub(super) use ou_databases::system::family_of;
pub(super) use ou_databases::text::trim as js_trim;
pub(super) use ou_db_ch::rollup::{compute_entity_key, key_for_container};
pub(super) use ou_model_hooks::DashboardUrl;
pub(super) use ou_telemetry::database_servers::DatabaseServerWrites;
pub(super) use ou_telemetry::database_workloads::{
    WorkloadDatabase, WorkloadSettings, WorkloadSource,
};
pub(super) use ou_workers::execution::{CronRunReport, JobDeadline};
pub(super) use ou_workers::ExecutorDeps;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::types::Uuid;
pub(super) use sqlx::Row;
pub(super) use std::cmp::Ordering;
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::time::{Duration, Instant};

pub(super) use crate::database_discovery::{AutoCreateBudget, DatabaseDiscoverySettings};

/// The job's name.
pub(super) const JOB_NAME: &str = "DatabaseServer:DiscoverContainerDatabases";

/// `RUN_BUDGET_MS`: no parent is started after this much of a run.
pub const RUN_BUDGET: Duration = Duration::from_secs(4 * 60);

/// `DISCOVERY_CACHE_NAMESPACE` and `CURSOR_KEY`, as `GlobalCache` joins them.
pub const CURSOR_CACHE_KEY: &str = "database-server-discovery-discover-container-databases-cursor";

/// `CURSOR_TTL_SECONDS`.
pub(super) const CURSOR_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `PARENT_PAGE_SIZE`.
pub const PARENT_PAGE_SIZE: i64 = 1000;

/// `MAX_PARENTS_PER_PLATFORM`.
pub const MAX_PARENTS_PER_PLATFORM: i64 = 50_000;

/// `MAX_DISTINCT_IMAGES_PER_CLUSTER`.
pub const MAX_DISTINCT_IMAGES_PER_CLUSTER: i64 = 20_000;

/// `MAX_CANDIDATE_PODS_PER_CLUSTER`.
pub const MAX_CANDIDATE_PODS_PER_CLUSTER: i64 = 5000;

/// `MAX_STATEFULSETS_PER_CLUSTER`.
pub const MAX_STATEFULSETS_PER_CLUSTER: i64 = 2000;

/// `MAX_CONTAINER_ROWS_PER_CLUSTER`.
pub const MAX_CONTAINER_ROWS_PER_CLUSTER: i64 = 10_000;

/// `CONTAINER_PAGE_SIZE`.
pub const CONTAINER_PAGE_SIZE: i64 = 1000;

/// `MAX_CONTAINERS_PER_HOST`.
pub const MAX_CONTAINERS_PER_HOST: i64 = 10_000;

/// `MAX_DATABASES_PER_PARENT`.
pub const MAX_DATABASES_PER_PARENT: usize = 200;

/// `MEMBER_FRESHNESS_WINDOW_MS`: a member counts only when its row is at most this much older
/// than its parent's newest.
pub const MEMBER_FRESHNESS_WINDOW_MS: i64 = 4 * 60 * 1000;

/// `STALE_HOST_INVENTORY_MS`: a host whose newest running container is older than this has
/// stopped reporting.
pub const STALE_HOST_INVENTORY_MS: i64 = 10 * 60 * 1000;

/// `MIN_OBSERVED_LIFETIME_MS`: a workload gets a new row only once a member has lived this long.
pub const MIN_OBSERVED_LIFETIME_MS: i64 = 10 * 60 * 1000;

/// `MAX_WORKLOAD_ROWS_PER_PARENT`.
pub(super) const MAX_WORKLOAD_ROWS_PER_PARENT: i64 = 1000;

/// `STOPPED_CONTAINER_STATES`.
pub(super) const STOPPED_CONTAINER_STATES: [&str; 3] = ["exited", "dead", "created"];

/// `DEFAULT_COLLECTOR_STALE_MINUTES`, `MIN_COLLECTOR_STALE_MINUTES`,
/// `COLLECTOR_HEARTBEAT_LAG_MINUTES`.
pub(super) const DEFAULT_COLLECTOR_STALE_MINUTES: i64 = 15;
pub(super) const MIN_COLLECTOR_STALE_MINUTES: i64 = 10;
pub(super) const COLLECTOR_HEARTBEAT_LAG_MINUTES: i64 = 7;

/// `DEFAULT_AUTO_ARCHIVE_DAYS`, `MIN_AUTO_ARCHIVE_DAYS`.
pub(super) const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 7;
pub(super) const MIN_AUTO_ARCHIVE_DAYS: i64 = 1;

/// `DISTINCT_CONTAINER_IMAGES_SQL`.
pub const DISTINCT_CONTAINER_IMAGES_SQL: &str = r#"/* DatabaseServer:DiscoverContainerDatabases: distinct container images */
SELECT DISTINCT k."image" AS "image"
FROM "KubernetesContainer" k
WHERE k."projectId" = $1
  AND k."kubernetesClusterId" = $2
  AND k."deletedAt" IS NULL
  AND k."image" IS NOT NULL
LIMIT $3"#;

/// `POD_INVENTORY_SQL`.
pub const POD_INVENTORY_SQL: &str = r#"/* DatabaseServer:DiscoverContainerDatabases: pod inventory */
SELECT COUNT(*)::int AS "podCount", MAX(r."lastSeenAt") AS "newestSeenAt"
FROM "KubernetesResource" r
WHERE r."projectId" = $1
  AND r."kubernetesClusterId" = $2
  AND r."kind" = 'Pod'
  AND r."deletedAt" IS NULL"#;

/// `CANDIDATE_PODS_SQL`: the pods that could be a database, each container projected to its
/// name, image, declared ports, reduced command line and status - never its `env`, argument
/// values or script text. `$1` project, `$2` cluster, `$3` operator label keys, `$4` chart
/// names, `$5` database images, `$6` the run's salt, `$7` the limit, `$8` the known words.
pub fn candidate_pods_sql() -> String {
    format!(
        r#"/* DatabaseServer:DiscoverContainerDatabases: candidate database pods */
SELECT
  r."namespaceKey" AS "namespaceKey",
  r."name" AS "name",
  r."phase" AS "phase",
  r."labels" AS "labels",
  r."ownerReferences" AS "ownerReferences",
  r."lastSeenAt" AS "lastSeenAt",
  r."resourceCreationTimestamp" AS "resourceCreationTimestamp",
  r."createdAt" AS "createdAt",
  COALESCE((
    SELECT jsonb_agg(
      jsonb_build_object(
        'name', c.value -> 'name',
        'image', c.value -> 'image',
        'ports', COALESCE((
          SELECT jsonb_agg(p.value -> 'containerPort' ORDER BY p.ordinality)
          FROM jsonb_array_elements(
            CASE WHEN jsonb_typeof(c.value -> 'ports') = 'array'
              THEN c.value -> 'ports' ELSE '[]'::jsonb END
          ) WITH ORDINALITY AS p(value, ordinality)
          WHERE jsonb_typeof(p.value) = 'object'
        ), '[]'::jsonb),
        'command', {command},
        'ready', cs.value -> 'ready',
        'state', cs.value -> 'state'
      )
      ORDER BY c.ordinality
    )
    FROM jsonb_array_elements(
      CASE WHEN jsonb_typeof(r."spec" -> 'containers') = 'array'
        THEN r."spec" -> 'containers' ELSE '[]'::jsonb END
    ) WITH ORDINALITY AS c(value, ordinality)
    CROSS JOIN LATERAL (
      SELECT
        (CASE WHEN jsonb_typeof(c.value -> 'command') = 'array'
          THEN c.value -> 'command' ELSE '[]'::jsonb END)
        || (CASE WHEN jsonb_typeof(c.value -> 'args') = 'array'
          THEN c.value -> 'args' ELSE '[]'::jsonb END) AS argv
    ) AS v
    LEFT JOIN LATERAL (
      SELECT s.value
      FROM jsonb_array_elements(
        CASE WHEN jsonb_typeof(r."status" -> 'containerStatuses') = 'array'
          THEN r."status" -> 'containerStatuses' ELSE '[]'::jsonb END
      ) AS s(value)
      WHERE jsonb_typeof(s.value) = 'object'
        AND s.value ->> 'name' = c.value ->> 'name'
      LIMIT 1
    ) AS cs ON true
    WHERE jsonb_typeof(c.value) = 'object'
  ), '[]'::jsonb) AS "containers",
  (
    SELECT jsonb_build_object(
      'status', rc.value -> 'status',
      'lastTransitionTime', rc.value -> 'lastTransitionTime'
    )
    FROM jsonb_array_elements(
      CASE WHEN jsonb_typeof(r."status" -> 'conditions') = 'array'
        THEN r."status" -> 'conditions' ELSE '[]'::jsonb END
    ) AS rc(value)
    WHERE jsonb_typeof(rc.value) = 'object'
      AND rc.value ->> 'type' = 'Ready'
    LIMIT 1
  ) AS "readyCondition"
FROM "KubernetesResource" r
WHERE r."projectId" = $1
  AND r."kubernetesClusterId" = $2
  AND r."kind" = 'Pod'
  AND r."deletedAt" IS NULL
  AND (
    r."labels" ?| $3::text[]
    OR lower(btrim(r."labels" ->> 'app.kubernetes.io/name')) = ANY($4::text[])
    OR EXISTS (
      SELECT 1
      FROM "KubernetesContainer" k
      WHERE k."projectId" = r."projectId"
        AND k."kubernetesClusterId" = r."kubernetesClusterId"
        AND k."podNamespaceKey" = r."namespaceKey"
        AND k."podName" = r."name"
        AND k."deletedAt" IS NULL
        AND k."image" = ANY($5::text[])
    )
  )
ORDER BY md5(r."namespaceKey" || $6::text), r."namespaceKey", r."name"
LIMIT $7"#,
        command = container_command_projection_sql("v.argv", "$8::text[]"),
    )
}

/// Where a database runs (`DiscoveryPlatform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryPlatform {
    /// A Kubernetes cluster.
    Kubernetes,
    /// A Docker host.
    Docker,
    /// A Podman host.
    Podman,
}

impl DiscoveryPlatform {
    /// `PLATFORMS`, in the order they are listed.
    const ALL: [Self; 3] = [Self::Kubernetes, Self::Docker, Self::Podman];

    /// Its word (`DiscoveryPlatform`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetes",
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    /// `platformName`.
    fn name(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes",
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }

    /// `parentKindLabel`.
    fn kind_label(self) -> String {
        match self {
            Self::Kubernetes => "Kubernetes clusters".to_string(),
            other => format!("{} hosts", other.name()),
        }
    }

    /// The table its parents are kept in, and the column of their identifier.
    fn parent_table(self) -> (&'static str, &'static str) {
        match self {
            Self::Kubernetes => ("KubernetesCluster", "clusterIdentifier"),
            Self::Docker => ("DockerHost", "hostIdentifier"),
            Self::Podman => ("PodmanHost", "hostIdentifier"),
        }
    }

    /// The column of a database's row that names its parent.
    fn database_parent_column(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetesClusterId",
            Self::Docker => "dockerHostId",
            Self::Podman => "podmanHostId",
        }
    }
}

/// A connected cluster or host (`DiscoveryParent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryParent {
    /// Where it runs.
    pub platform: DiscoveryPlatform,
    /// Its row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// `clusterIdentifier` / `hostIdentifier`.
    pub identifier: String,
    /// Its own `lastSeenAt`, in epoch milliseconds.
    pub last_seen_at: Option<i64>,
}

/// `parentRotationKey`.
pub fn parent_rotation_key(parent: &DiscoveryParent) -> String {
    format!("{}|{}", parent.id, parent.platform.as_str())
}

/// `parentLabel`.
pub(super) fn parent_label(parent: &DiscoveryParent) -> String {
    let kind = match parent.platform {
        DiscoveryPlatform::Kubernetes => "Kubernetes cluster".to_string(),
        other => format!("{} host", other.name()),
    };
    format!("{kind} {} (project {})", parent.id, parent.project_id)
}

/// JavaScript's `<` on strings: by UTF-16 code units.
pub(super) fn js_compare(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `orderParentsForRun`: by rotation key, started just after the parent the previous run
/// visited last and wrapped around; duplicates dropped.
pub fn order_parents_for_run(
    parents: Vec<DiscoveryParent>,
    cursor: Option<&str>,
) -> Vec<DiscoveryParent> {
    let mut by_key: HashMap<String, DiscoveryParent> = HashMap::new();
    for parent in parents {
        by_key.insert(parent_rotation_key(&parent), parent);
    }
    let mut sorted: Vec<(String, DiscoveryParent)> = by_key.into_iter().collect();
    sorted.sort_by(|a, b| js_compare(&a.0, &b.0));
    let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) else {
        return sorted.into_iter().map(|(_, parent)| parent).collect();
    };
    let start = sorted
        .iter()
        .position(|(key, _)| js_compare(key, cursor) == Ordering::Greater);
    let mut ordered: Vec<DiscoveryParent> = sorted.into_iter().map(|(_, parent)| parent).collect();
    if let Some(start) = start.filter(|start| *start > 0) {
        ordered.rotate_left(start);
    }
    ordered
}

/// `dedupeParentsByIdentifier`: one parent per platform, project and identifier - the most
/// recently seen (ties: the smaller id); the others are skipped. Order is kept.
pub fn dedupe_parents_by_identifier(
    parents: Vec<DiscoveryParent>,
) -> (Vec<DiscoveryParent>, Vec<DiscoveryParent>) {
    let identity = |parent: &DiscoveryParent| {
        format!(
            "{}\u{0}{}\u{0}{}",
            parent.platform.as_str(),
            parent.project_id,
            js_trim(&parent.identifier).to_lowercase()
        )
    };
    let seen_at = |parent: &DiscoveryParent| parent.last_seen_at.unwrap_or(i64::MIN);
    let mut best: HashMap<String, usize> = HashMap::new();
    for (index, parent) in parents.iter().enumerate() {
        let key = identity(parent);
        let better = match best.get(&key).and_then(|at| parents.get(*at)) {
            None => true,
            Some(current) => {
                seen_at(parent) > seen_at(current)
                    || (seen_at(parent) == seen_at(current)
                        && js_compare(&parent.id.to_string(), &current.id.to_string())
                            == Ordering::Less)
            }
        };
        if better {
            best.insert(key, index);
        }
    }
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for (index, parent) in parents.iter().enumerate() {
        if best.get(&identity(parent)) == Some(&index) {
            kept.push(parent.clone());
        } else {
            skipped.push(parent.clone());
        }
    }
    (kept, skipped)
}

/// A member's timestamps (`MemberTiming`), in epoch milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemberTiming {
    /// When its row was refreshed last.
    pub last_seen_at: Option<i64>,
    /// The pod's or container's own creation.
    pub resource_creation_timestamp: Option<i64>,
    /// When its row first appeared.
    pub created_at: Option<i64>,
}

/// `newestSeenAt`.
pub fn newest_seen_at<'a>(timings: impl IntoIterator<Item = &'a MemberTiming>) -> Option<i64> {
    timings
        .into_iter()
        .filter_map(|timing| timing.last_seen_at)
        .max()
}

/// `isFreshMember`: refreshed with the rest of its parent's inventory; a row or parent without
/// timestamps cannot be judged stale.
pub fn is_fresh_member(last_seen_at: Option<i64>, newest: Option<i64>) -> bool {
    match (last_seen_at, newest) {
        (Some(seen), Some(newest)) => seen >= newest - MEMBER_FRESHNESS_WINDOW_MS,
        _ => true,
    }
}

/// `observedLifetimeMs`.
pub fn observed_lifetime_ms(member: &MemberTiming) -> Option<i64> {
    let seen = member.last_seen_at?;
    let started = member.resource_creation_timestamp.or(member.created_at)?;
    Some(seen - started)
}

/// `hasProvenLifetime`.
pub fn has_proven_lifetime(member: &MemberTiming) -> bool {
    observed_lifetime_ms(member).is_some_and(|lifetime| lifetime >= MIN_OBSERVED_LIFETIME_MS)
}

/// `toTime` of a stored text: a date JavaScript's `new Date` reads.
pub(super) fn text_time(value: Option<&Value>) -> Option<i64> {
    let text = js_trim(value?.as_str()?);
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp_millis());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(time) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Some(time.and_utc().timestamp_millis());
        }
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc().timestamp_millis())
}

/// `readText`: a text trimmed; empty for anything else.
pub(super) fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

/// A workload's row: its id, workload identifier and instance count.
pub(super) type WorkloadCountRow = (Uuid, Option<String>, Option<i32>);

/// What one run did (`DiscoveryStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveryStats {
    /// Parents visited.
    pub parents: u64,
    /// Parents whose discovery failed.
    pub failed_parents: u64,
    /// Databases written.
    pub databases: u64,
    /// Of them, made this run.
    pub created: u64,
    /// New workloads their project's budget held back.
    pub over_budget: u64,
    /// New workloads waiting to prove they are long-lived.
    pub deferred: u64,
    /// Rows whose workload runs no member any more.
    pub scaled_to_zero: u64,
}

/// `listConnectedParents`: every connected parent of one platform, across all projects, paged by
/// id; one without an identifier has nothing to key its databases by.
pub(super) async fn list_connected_parents(
    deps: &ExecutorDeps,
    platform: DiscoveryPlatform,
) -> Result<Vec<DiscoveryParent>, sqlx::Error> {
    let (table, identifier_column) = platform.parent_table();
    let sql = format!(
        r#"SELECT _id, "projectId", "{identifier_column}" AS identifier, "lastSeenAt"
           FROM "{table}"
           WHERE "otelCollectorStatus" = 'connected' AND "deletedAt" IS NULL
           ORDER BY _id ASC
           OFFSET $1 LIMIT $2"#
    );
    let mut parents = Vec::new();
    let mut skip: i64 = 0;
    loop {
        let page: Vec<ParentRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
            .bind(skip)
            .bind(PARENT_PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await?;
        let count = i64::try_from(page.len()).unwrap_or(i64::MAX);
        for (id, project_id, identifier, last_seen_at) in page {
            let identifier = js_trim(identifier.as_deref().unwrap_or("")).to_string();
            if identifier.is_empty() {
                continue;
            }
            parents.push(DiscoveryParent {
                platform,
                id,
                project_id,
                identifier,
                last_seen_at: millis(last_seen_at),
            });
        }
        if count < PARENT_PAGE_SIZE {
            break;
        }
        if skip + PARENT_PAGE_SIZE >= MAX_PARENTS_PER_PLATFORM {
            tracing::warn!(
                "{JOB_NAME}: at least {MAX_PARENTS_PER_PLATFORM} connected {}; the ones beyond them were not listed this run",
                platform.kind_label()
            );
            break;
        }
        skip += PARENT_PAGE_SIZE;
    }
    Ok(parents)
}

/// `discoverDatabases`: one run - every platform listed, the parents deduplicated and ordered
/// from the cursor, each visited until the budget is spent or the deadline passes. How many
/// parents were visited.
pub async fn discover_container_databases(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> u64 {
    let started = Instant::now();
    // Rotates which namespaces and workloads a cap leaves out, run to run.
    let run_salt = Utc::now().timestamp_millis().to_string();
    let dashboard = DashboardUrl::from_env(&deps.env);
    let mut run = Run {
        deps,
        writes: DatabaseServerWrites {
            pool: &deps.pool,
            service: &deps.service,
            dashboard: &dashboard,
        },
        settings: workload_settings(&deps.env),
        auto_create_budget: DatabaseDiscoverySettings::of(&deps.env).auto_create_budget,
        budget: AutoCreateBudget::default(),
        stats: DiscoveryStats::default(),
        cluster_count_memo: HashMap::new(),
        run_salt,
    };

    // Each platform listed on its own: a Kubernetes outage never stops Docker.
    let mut listed = Vec::new();
    for platform in DiscoveryPlatform::ALL {
        match list_connected_parents(deps, platform).await {
            Ok(parents) => listed.extend(parents),
            Err(error) => {
                tracing::error!(
                    "{JOB_NAME}: listing connected {} failed: {error}",
                    platform.kind_label()
                );
                report.failed(error.to_string());
            }
        }
    }
    let (parents, skipped) = dedupe_parents_by_identifier(listed);
    if !skipped.is_empty() {
        tracing::warn!(
            "{JOB_NAME}: {} connected cluster(s) / host(s) share an identifier with a more recently seen one and were not discovered (a duplicate registration): {}",
            skipped.len(),
            skipped
                .iter()
                .take(10)
                .map(parent_label)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if parents.is_empty() {
        return 0;
    }

    let cursor = match deps.cache.get(CURSOR_CACHE_KEY).await {
        Ok(cursor) => cursor,
        Err(error) => {
            tracing::error!(
                "{JOB_NAME}: reading the rotation cursor failed; starting from the first connected cluster / host: {error}"
            );
            None
        }
    };
    let ordered = order_parents_for_run(parents, cursor.as_deref());
    let mut visited: usize = 0;
    let mut cursor_writable = true;
    let mut stopped_at_deadline = false;
    let mut first_error: Option<String> = None;
    for parent in &ordered {
        // No parent is started once the run's deadline passed, not even the first.
        if deadline.has_passed() {
            stopped_at_deadline = true;
            break;
        }
        if visited > 0 && started.elapsed() >= RUN_BUDGET {
            break;
        }
        // The cursor moves before the work: a parent that kills the worker is passed over next run.
        match deps
            .cache
            .set(CURSOR_CACHE_KEY, parent_rotation_key(parent), CURSOR_TTL)
            .await
        {
            Ok(()) => cursor_writable = true,
            Err(error) => {
                if cursor_writable {
                    tracing::error!(
                        "{JOB_NAME}: saving the rotation cursor failed; the next run may revisit these clusters / hosts first: {error}"
                    );
                }
                cursor_writable = false;
            }
        }
        visited += 1;
        run.stats.parents += 1;
        let done = match parent.platform {
            DiscoveryPlatform::Kubernetes => run.discover_kubernetes_cluster(parent).await,
            _ => run.discover_container_host(parent).await,
        };
        if let Err(error) = done {
            if run.stats.failed_parents == 0 {
                first_error = Some(error.to_string());
            }
            run.stats.failed_parents += 1;
            tracing::error!(
                "{JOB_NAME}: discovery failed for {}: {error}",
                parent_label(parent)
            );
        }
    }
    if visited < ordered.len() {
        if stopped_at_deadline {
            tracing::warn!(
                "{JOB_NAME}: visited {visited} of {} connected clusters / hosts before the run's deadline passed (its time limit, or its lease lost); the next run continues with the rest",
                ordered.len()
            );
        } else {
            tracing::warn!(
                "{JOB_NAME}: visited {visited} of {} connected clusters / hosts within the {} s run budget; the next run continues with the rest",
                ordered.len(),
                RUN_BUDGET.as_secs()
            );
        }
    }
    let stats = run.stats;
    if stats.over_budget > 0 {
        tracing::warn!(
            "{JOB_NAME}: {} new database workload(s) were not created because their project reached its auto-create budget (DATABASE_SERVER_AUTO_CREATE_BUDGET)",
            stats.over_budget
        );
    }
    if stats.databases > 0
        || stats.failed_parents > 0
        || stats.deferred > 0
        || stats.scaled_to_zero > 0
    {
        tracing::debug!(
            "{JOB_NAME}: upserted {} database workload(s) ({} new, {} waiting to prove they are long-lived, {} scaled to zero) across {} connected cluster(s) / host(s); {} failed",
            stats.databases,
            stats.created,
            stats.deferred,
            stats.scaled_to_zero,
            stats.parents,
            stats.failed_parents
        );
    }
    report.partial(
        "connected clusters and hosts",
        stats.failed_parents,
        stats.parents - stats.failed_parents,
        first_error,
    );
    stats.parents
}
