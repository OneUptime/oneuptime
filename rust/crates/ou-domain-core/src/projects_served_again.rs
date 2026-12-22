//! A project served again - unblocked, or its subscriptions active again - has its probes' work
//! made due now and each probe told (`ProjectsServedAgain`, `#12697`, `#15578`).
//!
//! Ports Node's `packages/Common/Server/Utils/Probe/ProjectsServedAgain.ts`. Never fails its
//! caller: the project update is already saved, and any missed row comes due when its set-aside
//! ends.

use crate::probe_pending_work::{self, feature};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashSet;
use uuid::Uuid;

/// `SET_ASIDE_FOR_MINUTES` (15) + `SET_ASIDE_SPREAD_IN_MINUTES` (5) + 1 minute clock skew margin.
pub const RESUME_DUE_WITHIN_MINUTES: i64 = 15 + 5 + 1;

/// Subscription statuses treated as active/served (`SubscriptionStatusUtil.getActiveSubscriptionStatuses`).
pub const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];

/// The projects among `$1` that are served (`SERVED_PROJECTS_STATEMENT`).
pub const SERVED_PROJECTS_STATEMENT: &str = r#"
SELECT p."_id"
FROM "Project" p
WHERE p."_id" = ANY($1::uuid[])
  AND p."deletedAt" IS NULL
  AND p."isBlocked" = false
  AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
  AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
"#;

/// Parent table whose probe works rows that name no probe of their own (`OpenStackCloudCheck`).
#[derive(Debug, Clone, Copy)]
pub struct ParentProbe {
    pub table: &'static str,
    pub id_column: &'static str,
    pub probe_column: &'static str,
}

/// One table whose due rows a probe claims and sets aside (`ProbeWorkTable`).
#[derive(Debug, Clone, Copy)]
pub struct ProbeWorkTable {
    pub table: &'static str,
    pub due_columns: &'static [&'static str],
    pub features: &'static [&'static str],
    pub probe_column: &'static str,
    pub parent_probe: Option<ParentProbe>,
    pub where_sql: &'static str,
}

/// Every table a probe's claim sets rows aside in (`PROBE_WORK_TABLES`).
pub const PROBE_WORK_TABLES: [ProbeWorkTable; 9] = [
    ProbeWorkTable {
        table: "MonitorProbe",
        due_columns: &["nextPingAt"],
        features: &[feature::MONITORS],
        probe_column: "probeId",
        parent_probe: None,
        where_sql: r#""probeId" IS NOT NULL AND "isEnabled" = true"#,
    },
    ProbeWorkTable {
        table: "NetworkDevice",
        due_columns: &["nextPollAt"],
        features: &[feature::NETWORK_DEVICES],
        probe_column: "probeId",
        parent_probe: None,
        where_sql: r#""probeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "VMwareVCenter",
        due_columns: &["nextCollectionAt"],
        features: &[feature::VMWARE],
        probe_column: "collectionProbeId",
        parent_probe: None,
        where_sql: r#""collectionProbeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "XcpNgConnection",
        due_columns: &["nextCollectionAt"],
        features: &[feature::XCP_NG],
        probe_column: "collectionProbeId",
        parent_probe: None,
        where_sql: r#""collectionProbeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "StorageArrayConnection",
        due_columns: &["nextCollectionAt"],
        features: &[feature::STORAGE_ARRAY],
        probe_column: "collectionProbeId",
        parent_probe: None,
        where_sql: r#""collectionProbeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "Host",
        due_columns: &["nextCollectionAt"],
        features: &[feature::HOST_COLLECTION],
        probe_column: "collectionProbeId",
        parent_probe: None,
        where_sql: r#""collectionMethod" = 'Probe' AND "collectionProbeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "OpenStackCloud",
        due_columns: &["nextCollectionAt"],
        features: &[feature::OPENSTACK_WORK],
        probe_column: "collectionProbeId",
        parent_probe: None,
        where_sql: r#""collectionProbeId" IS NOT NULL"#,
    },
    ProbeWorkTable {
        table: "OpenStackCloudCheck",
        due_columns: &["nextApiCheckAt", "nextLifecycleCheckAt"],
        features: &[feature::OPENSTACK_CHECKS],
        probe_column: "probeId",
        parent_probe: Some(ParentProbe {
            table: "OpenStackCloud",
            id_column: "openStackCloudId",
            probe_column: "collectionProbeId",
        }),
        where_sql: r#"(
            "probeId" IS NOT NULL
            OR "openStackCloudId" IN (
                SELECT c."_id" FROM "OpenStackCloud" c
                WHERE c."projectId" = ANY($1::uuid[])
                  AND c."collectionProbeId" IS NOT NULL
            )
        )"#,
    },
    ProbeWorkTable {
        table: "DataStore",
        due_columns: &["nextTableHealthCollectionAt", "nextContentScanAt"],
        features: &[feature::DATA_OBSERVABILITY, feature::DATA_SECURITY],
        probe_column: "scanProbeId",
        parent_probe: None,
        where_sql: r#""scanProbeId" IS NOT NULL"#,
    },
];

/// Whether `status` counts as active/served (`SubscriptionStatusUtil.isSubscriptionActive`):
/// `None` (no subscription status recorded) or one of `active`, `trialing`, `past_due`.
pub fn is_subscription_status_active(status: Option<&str>) -> bool {
    match status.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(status) => ACTIVE_SUBSCRIPTION_STATUSES.contains(&status),
    }
}

/// Whether writing these Project columns may serve a project again (`ProjectsServedAgain.mayServeAgain`):
/// `isBlocked` written `false`, or either subscription status written to an active/served value
/// (including explicit `None`/null).
pub fn may_serve_again(
    is_blocked: Option<bool>,
    flat_status: Option<Option<&str>>,
    metered_status: Option<Option<&str>>,
) -> bool {
    is_blocked == Some(false)
        || flat_status.is_some_and(is_subscription_status_active)
        || metered_status.is_some_and(is_subscription_status_active)
}

/// Builds the CTE that makes due-within-window (or NULL) rows of `table` due at `$2` and returns
/// distinct `"probeId"` values (`getResumeStatement`).
pub fn resume_statement(table: &ProbeWorkTable) -> String {
    let assignments = table
        .due_columns
        .iter()
        .map(|column| {
            format!(
                r#""{column}" = CASE WHEN "{column}" > $3::timestamptz THEN "{column}" ELSE LEAST(COALESCE("{column}", $2::timestamptz), $2::timestamptz) END"#
            )
        })
        .collect::<Vec<_>>()
        .join(",\n        ");

    let is_any_due = table
        .due_columns
        .iter()
        .map(|column| format!(r#""{column}" IS NULL OR "{column}" <= $3::timestamptz"#))
        .collect::<Vec<_>>()
        .join("\n          OR ");

    let (returning, probe_expr, parent_join) = match table.parent_probe {
        Some(parent) => (
            format!(r#""{}", "{}""#, table.probe_column, parent.id_column),
            format!(
                r#"COALESCE(md."{}", parent."{}")"#,
                table.probe_column, parent.probe_column
            ),
            format!(
                r#"
    LEFT JOIN "{}" parent ON parent."_id" = md."{}""#,
                parent.table, parent.id_column
            ),
        ),
        None => (
            format!(r#""{}""#, table.probe_column),
            format!(r#"md."{}""#, table.probe_column),
            String::new(),
        ),
    };

    format!(
        r#"
WITH "madeDue" AS (
    UPDATE "{}"
    SET {assignments}
    WHERE "projectId" = ANY($1::uuid[])
      AND "deletedAt" IS NULL
      AND {}
      AND (
          {is_any_due}
      )
    RETURNING {returning}
)
SELECT DISTINCT {probe_expr}::text AS "probeId"
FROM "madeDue" md{parent_join}
WHERE {probe_expr} IS NOT NULL
"#,
        table.table, table.where_sql
    )
}

/// Before a write to `project_ids`: returns the subset currently served if `may_serve` is `true`,
/// or `None` when the write cannot serve a project again (or when reading failed).
pub async fn read_served_before(
    pool: &PgPool,
    project_ids: &[Uuid],
    may_serve: bool,
) -> Option<HashSet<Uuid>> {
    if !may_serve {
        return None;
    }
    read_served(pool, project_ids).await
}

/// Returns the subset of `project_ids` currently served (`ProjectsServedAgain.readServed`).
/// Returns `None` on database error (never fails its caller).
pub async fn read_served(pool: &PgPool, project_ids: &[Uuid]) -> Option<HashSet<Uuid>> {
    let unique: Vec<Uuid> = project_ids
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if unique.is_empty() {
        return Some(HashSet::new());
    }
    let active: Vec<&str> = ACTIVE_SUBSCRIPTION_STATUSES.to_vec();
    match sqlx::query_scalar::<_, Uuid>(SERVED_PROJECTS_STATEMENT)
        .bind(&unique)
        .bind(&active)
        .fetch_all(pool)
        .await
    {
        Ok(ids) => Some(ids.into_iter().collect()),
        Err(err) => {
            tracing::error!(
                error = %err,
                "ProjectsServedAgain could not read whether projects are served; any served again has its probe work picked up when it next comes due"
            );
            None
        }
    }
}

/// After a write to `project_ids`: for each project now served that was not in `served_before`,
/// makes its set-aside probe rows due now across all 9 [`PROBE_WORK_TABLES`] and marks those
/// probes pending in `cache`. Never fails its caller.
pub async fn resume(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    project_ids: &[Uuid],
    served_before: Option<&HashSet<Uuid>>,
) {
    resume_at(pool, cache, project_ids, served_before, Utc::now()).await;
}

/// Testable variant of [`resume`] taking an explicit `now`.
pub async fn resume_at(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    project_ids: &[Uuid],
    served_before: Option<&HashSet<Uuid>>,
    now: DateTime<Utc>,
) {
    let Some(served_before) = served_before else {
        return;
    };
    let not_served_before: Vec<Uuid> = project_ids
        .iter()
        .copied()
        .filter(|id| !served_before.contains(id))
        .collect();
    if not_served_before.is_empty() {
        return;
    }
    let Some(served_now) = read_served(pool, &not_served_before).await else {
        return;
    };
    if served_now.is_empty() {
        return;
    }
    let resumed_projects: Vec<Uuid> = served_now.into_iter().collect();
    let cutoff = now + Duration::minutes(RESUME_DUE_WITHIN_MINUTES);
    let mut probes_told: HashSet<String> = HashSet::new();
    for table in &PROBE_WORK_TABLES {
        let probe_ids = resume_table(pool, cache, table, &resumed_projects, now, cutoff).await;
        probes_told.extend(probe_ids);
    }
    tracing::info!(
        project_count = resumed_projects.len(),
        probes_told = probes_told.len(),
        "Projects are served again: their probe work is due now"
    );
}

async fn resume_table(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    table: &ProbeWorkTable,
    project_ids: &[Uuid],
    now: DateTime<Utc>,
    cutoff: DateTime<Utc>,
) -> Vec<String> {
    let sql = resume_statement(table);
    let probe_ids: Vec<String> = match sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
        .bind(project_ids)
        .bind(now)
        .bind(cutoff)
        .fetch_all(pool)
        .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(
                table = table.table,
                error = %err,
                "ProjectsServedAgain could not make probe rows due now; they are picked up when they next come due"
            );
            return Vec::new();
        }
    };
    if let Some(cache) = cache {
        for probe_id in &probe_ids {
            for feature_name in table.features {
                probe_pending_work::mark_pending_at(cache, probe_id, feature_name, now).await;
            }
        }
    }
    probe_ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn may_serve_again_matches_node_rules() {
        assert!(may_serve_again(Some(false), None, None));
        assert!(!may_serve_again(Some(true), None, None));
        assert!(may_serve_again(None, Some(Some("active")), None));
        assert!(may_serve_again(None, Some(Some("trialing")), None));
        assert!(may_serve_again(None, Some(Some("past_due")), None));
        assert!(may_serve_again(None, Some(None), None));
        assert!(may_serve_again(None, None, Some(Some("active"))));
        assert!(!may_serve_again(None, Some(Some("canceled")), None));
        assert!(!may_serve_again(None, None, Some(Some("unpaid"))));
        assert!(!may_serve_again(None, None, None));
    }

    #[test]
    fn resume_statement_builds_for_every_probe_work_table() {
        assert_eq!(PROBE_WORK_TABLES.len(), 9);
        for table in &PROBE_WORK_TABLES {
            let sql = resume_statement(table);
            assert!(sql.contains(table.table), "{}", table.table);
            for col in table.due_columns {
                assert!(sql.contains(col), "{} missing {col}", table.table);
            }
            if let Some(parent) = table.parent_probe {
                assert!(sql.contains(parent.table), "missing parent join");
            }
        }
    }

    #[tokio::test]
    async fn projects_served_again_pg_resume_covers_all_9_tables_and_early_exits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "isBlocked", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ServedAgain', $2, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("sa-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "name", "slug", "key", "probeVersion", "isGlobalProbe", "createdAt", "updatedAt", "version")
               VALUES ($1, 'P1', $2, 'k', '1.0.0', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(probe_id)
        .bind(format!("p-{}", probe_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" (
                   "_id", "projectId", "probeId", "name", "slug", "hostname",
                   "nextPollAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'sw1', 'sw1', '10.0.0.1', NOW() + INTERVAL '5 minutes', NOW(), NOW(), 1)"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(probe_id)
        .execute(&pool)
        .await?;

        // 1. read_served_before with may_serve=false -> None; empty slice -> Some(empty); live pid -> Some({pid})
        assert!(read_served_before(&pool, &[pid], false).await.is_none());
        assert_eq!(read_served(&pool, &[]).await, Some(HashSet::new()));
        let before = read_served_before(&pool, &[pid], true)
            .await
            .ok_or("expected set")?;
        assert!(before.contains(&pid));

        // 2. resume early exits: None served_before, already served before, unserved project
        let cache = ou_cache::LocalCacheBackend::new(100);
        resume(&pool, Some(&cache), &[pid], None).await;
        resume(&pool, Some(&cache), &[pid], Some(&before)).await;
        resume(
            &pool,
            Some(&cache),
            &[Uuid::new_v4()],
            Some(&HashSet::new()),
        )
        .await;

        // 3. Full resume across all 9 tables with empty served_before -> makes NetworkDevice due now and marks probe pending!
        resume(&pool, Some(&cache), &[pid], Some(&HashSet::new())).await;

        // 4. Closed pool error paths (read_served -> None, resume_table logs error cleanly)
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        assert!(read_served(&closed, &[pid]).await.is_none());
        let empty = resume_table(
            &closed,
            None,
            &PROBE_WORK_TABLES[0],
            &[pid],
            Utc::now(),
            Utc::now(),
        )
        .await;
        assert!(empty.is_empty());
        Ok(())
    }
}
