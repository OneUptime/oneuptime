//! Each cluster's compliance summary, kept fresh (#9876, the pure parts of Node's
//! `Server/Utils/Kubernetes/KubernetesClusterComplianceSummary`).
//!
//! Kubernetes' Compliance page compares every cluster's hardening from the summary on
//! each cluster's record, so no visit scores a cluster. A summary is worked out from the
//! very answer the cluster's own Compliance page draws, and written when that page is
//! read (`storeQuietly`) and by the Kubernetes:RefreshComplianceSummaries job for each
//! cluster that is due (#12345). It is written as OneUptime's own bookkeeping, in one
//! statement without the update path's hooks: nobody changed the cluster, so nothing is
//! audited, no workflow runs, and `updatedAt` stays.
//!
//! The route and the job run the statements below; what they bind is worked out here.

use crate::compliance::api_types::KubernetesComplianceResponse;
use crate::compliance::summary::{
    get_kubernetes_compliance_summary_next_due_at, summarize_kubernetes_compliance,
    KubernetesComplianceSummary, KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
};
use chrono::{DateTime, Duration, Utc};

/// `MAX_SUMMARIES_PER_RUN`: the most clusters one run of the job scores; the rest are
/// next.
pub const MAX_SUMMARIES_PER_RUN: usize = 100;

/// `COMPLIANCE_SUMMARY_CHANGE_MARK_SQL`: a scoring's change mark - when the cluster is
/// due and when its inventory last changed, to the microsecond, in UTC whatever the
/// session's time zone. Read before a scoring and asked again by the statement that
/// writes its summary: still the same, nothing that marks the cluster due landed while
/// it scored, and its next scoring is due when the answer says; not the same, the
/// cluster stays due within the refresh interval. A change is never lost to a scoring
/// that ran beside it.
pub const COMPLIANCE_SUMMARY_CHANGE_MARK_SQL: &str = r#"concat_ws('|',
  to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'),
  COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'), '-'))"#;

/// `readChangeMark`'s statement: the cluster's change mark now, `$1` its `_id`; no row,
/// or a null mark, for a cluster that is gone.
pub const READ_CHANGE_MARK_SQL: &str = concat!(
    "SELECT ",
    r#"concat_ws('|',
  to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'),
  COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'), '-'))"#,
    r#" AS "changeMark" FROM "KubernetesCluster" WHERE "_id" = $1"#
);

/// `store`'s statement: `$1` the cluster's `_id`, `$2` the summary as JSON
/// ([`KubernetesComplianceSummaryWrite::summary_json`]), `$3` when it was worked out,
/// `$4` the change mark read before it was (or null), `$5` when it is due again if
/// nothing changed meanwhile, `$6` when it is due again if something did.
pub const STORE_COMPLIANCE_SUMMARY_SQL: &str = concat!(
    r#"UPDATE "KubernetesCluster"
          SET "complianceSummary" = $2::jsonb,
              "complianceSummaryRefreshedAt" = $3,
              "complianceSummaryDueAt" = CASE
                WHEN $4::text IS NOT NULL
                 AND "#,
    r#"concat_ws('|',
  to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'),
  COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'), '-'))"#,
    r#" = $4::text
                THEN $5::timestamptz
                ELSE LEAST("complianceSummaryDueAt", $6::timestamptz)
              END
        WHERE "_id" = $1"#
);

/// `SCORED_CLUSTERS_SQL`: the clusters the job looks after; no list shows an archived one.
pub const SCORED_CLUSTERS_SQL: &str = r#""isArchived" = false AND "deletedAt" IS NULL"#;

/// `findDueClusters`' statement: `$1` now, `$2` the run's limit - the clusters due, the
/// one due longest first, read by the index on (isArchived, complianceSummaryDueAt).
pub const FIND_DUE_CLUSTERS_SQL: &str = r#"SELECT "_id", "projectId", "name", "clusterIdentifier", "provider"
         FROM "KubernetesCluster"
        WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1
        ORDER BY "complianceSummaryDueAt"
        LIMIT $2"#;

/// `findDueClusters`' count, `$1` now: asked only when the due clusters fill the run.
pub const COUNT_DUE_CLUSTERS_SQL: &str = r#"SELECT count(*) AS "dueCount"
           FROM "KubernetesCluster"
          WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1"#;

/// The change mark [`COMPLIANCE_SUMMARY_CHANGE_MARK_SQL`] gives a row: its due time and
/// its inventory's change, each as `YYYY-MM-DDTHH:MM:SS.ffffff` in UTC, joined by `|`;
/// `-` for an inventory that never changed, and no due time (nor its `|`) when it has
/// none, as `concat_ws` skips a null.
pub fn compliance_summary_change_mark(
    due_at: Option<DateTime<Utc>>,
    inventory_changed_at: Option<DateTime<Utc>>,
) -> String {
    let format = |time: DateTime<Utc>| time.format("%Y-%m-%dT%H:%M:%S%.6f").to_string();
    let changed = inventory_changed_at.map_or_else(|| "-".to_string(), format);
    match due_at {
        Some(due_at) => format!("{}|{changed}", format(due_at)),
        None => changed,
    }
}

/// What `store` writes on the cluster's record (the parameters of
/// [`STORE_COMPLIANCE_SUMMARY_SQL`]): the summary of the answer, when it was worked out,
/// and when it is due again.
#[derive(Debug, Clone, PartialEq)]
pub struct KubernetesComplianceSummaryWrite {
    /// The summary (`complianceSummary`).
    pub summary: KubernetesComplianceSummary,
    /// `$2`: the summary as the JSON stored.
    pub summary_json: String,
    /// `$3`: when it was worked out (`complianceSummaryRefreshedAt`).
    pub refreshed_at: DateTime<Utc>,
    /// `$5`: when it is due again, nothing having changed while it was scored - its max
    /// age, spread, or an accepted finding's expiry before that.
    pub next_due_at: DateTime<Utc>,
    /// `$6`: when it is due again, something having changed while it was scored -
    /// within the refresh interval, unless it was due sooner.
    pub due_again_soon: DateTime<Utc>,
}

/// `store` without its write: the summary of a cluster's answer and when the cluster is
/// due again, as its statement binds them. The route (`storeQuietly`, after a person's
/// read) and the job (`refresh`) both write it; a failed write after a person's read is
/// logged ([`store_quietly_error_message`]), never handed on.
pub fn compliance_summary_to_store(
    cluster_id: &str,
    compliance: &KubernetesComplianceResponse,
    refreshed_at: DateTime<Utc>,
) -> KubernetesComplianceSummaryWrite {
    let summary = summarize_kubernetes_compliance(compliance, refreshed_at);
    let summary_json = serde_json::to_string(&summary).unwrap_or_default();
    KubernetesComplianceSummaryWrite {
        summary_json,
        next_due_at: get_kubernetes_compliance_summary_next_due_at(
            cluster_id,
            refreshed_at,
            compliance,
        ),
        due_again_soon: refreshed_at
            + Duration::minutes(KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES),
        refreshed_at,
        summary,
    }
}

/// What `storeQuietly` logs when the write fails.
pub fn store_quietly_error_message(cluster_id: &str, error: &str) -> String {
    format!("Kubernetes compliance summary of cluster {cluster_id} was not stored: {error}")
}

/// What `refreshDueClusters` logs of a cluster it could not score.
pub fn refresh_error_message(cluster_id: &str, error: &str) -> String {
    format!(
        "Kubernetes compliance summary of cluster {cluster_id} could not be worked out: {error}"
    )
}

/// `ComplianceSummaryCluster`: a cluster the job scores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplianceSummaryCluster {
    /// `id`.
    pub id: String,
    /// `projectId`.
    pub project_id: String,
    /// `name`.
    pub name: String,
    /// `provider`.
    pub provider: Option<String>,
}

/// `DueClusterRow`: a row of [`FIND_DUE_CLUSTERS_SQL`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DueClusterRow {
    /// `_id`.
    pub id: String,
    /// `projectId`.
    pub project_id: String,
    /// `name`.
    pub name: Option<String>,
    /// `clusterIdentifier`.
    pub cluster_identifier: Option<String>,
    /// `provider`.
    pub provider: Option<String>,
}

/// A due row as the job scores it: named by its name, else its identifier, else its id.
pub fn to_compliance_summary_cluster(row: &DueClusterRow) -> ComplianceSummaryCluster {
    ComplianceSummaryCluster {
        id: row.id.clone(),
        project_id: row.project_id.clone(),
        name: row
            .name
            .clone()
            .filter(|name| !name.is_empty())
            .or_else(|| {
                row.cluster_identifier
                    .clone()
                    .filter(|identifier| !identifier.is_empty())
            })
            .unwrap_or_else(|| row.id.clone()),
        provider: row.provider.clone().filter(|provider| !provider.is_empty()),
    }
}

/// How many clusters are due in all: the rows read, unless they fill the run, when
/// [`COUNT_DUE_CLUSTERS_SQL`] counted them (`None` when it was not asked).
pub fn due_cluster_count(rows_read: usize, limit: usize, counted: Option<u64>) -> u64 {
    // A count of rows: far below u64's bound.
    let read = rows_read as u64;
    if rows_read >= limit {
        read.max(counted.unwrap_or(0))
    } else {
        read
    }
}

/// `ComplianceSummaryRefreshResult`: what a run of the job did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComplianceSummaryRefreshResult {
    /// `refreshed`.
    pub refreshed: u64,
    /// `failed`.
    pub failed: u64,
    /// `left`: due but left for the next run, by the run's cap or its deadline.
    pub left: u64,
}

#[cfg(test)]
mod tests;
