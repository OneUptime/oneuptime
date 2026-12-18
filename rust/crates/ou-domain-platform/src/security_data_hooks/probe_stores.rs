//! A probe's stores made due at once, and their probes told (Node's `DataStoreService`'s
//! `makeDueNow` and `makeDueNowForProjects`, with `Utils/Probe/ClaimSetAside` and
//! `ProbePendingWorkHints`, at `9d77202ce4e`).
//!
//! The probes' claims set a store aside for up to a quarter of an hour at a time while nothing
//! may collect or scan it, and read only rows with a due time: a store added, turned back on or
//! given to a probe must not wait for either.

use super::common::SecurityDataHookDeps;
use chrono::{DateTime, Utc};
use ou_monitor::probe_extras::ProbePendingWorkHints;
use sqlx::PgPool;
use uuid::Uuid;

/// What a probe store comes due for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueColumn {
    /// Its tables' collection.
    TableHealth,
    /// Its content's scan.
    ContentScan,
}

impl DueColumn {
    /// Both.
    pub const ALL: [Self; 2] = [Self::TableHealth, Self::ContentScan];

    const fn column(self) -> &'static str {
        match self {
            Self::TableHealth => "nextTableHealthCollectionAt",
            Self::ContentScan => "nextContentScanAt",
        }
    }

    /// The probe work it comes due for (`ProbePendingWorkFeature`).
    pub const fn feature(self) -> &'static str {
        match self {
            Self::TableHealth => "dataObservability",
            Self::ContentScan => "dataSecurity",
        }
    }
}

/// Which stores are made due.
#[derive(Debug, Clone, Copy)]
pub enum ProbeStores<'a> {
    /// These.
    Named(&'a [Uuid]),
    /// Every one of these projects.
    OfProjects(&'a [Uuid]),
}

/// `getMakeDueNowStatement`: the stores a probe scans, due now in `columns` unless they are due
/// already; the probes they are on, each once. A store no probe scans is left as it is: its
/// schedule is the workers'.
pub async fn make_due_now(
    pool: &PgPool,
    stores: ProbeStores<'_>,
    columns: &[DueColumn],
    at: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let (id_column, ids) = match stores {
        ProbeStores::Named(ids) => ("_id", ids),
        ProbeStores::OfProjects(ids) => ("projectId", ids),
    };
    if ids.is_empty() || columns.is_empty() {
        return Ok(Vec::new());
    }
    let set: Vec<String> = columns
        .iter()
        .map(|column| {
            let column = column.column();
            format!(r#""{column}" = LEAST(COALESCE("{column}", $2::timestamptz), $2::timestamptz)"#)
        })
        .collect();
    let sql = format!(
        r#"WITH "madeDue" AS (
               UPDATE "DataStore" SET {}
               WHERE "{id_column}" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL AND "scanProbeId" IS NOT NULL
               RETURNING "scanProbeId"
           )
           SELECT DISTINCT "scanProbeId" FROM "madeDue""#,
        set.join(", ")
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .bind(at)
        .fetch_all(pool)
        .await
}

/// `ProbePendingWorkHints.markProbesPending`: each probe told of the work within seconds, not at
/// its fallback poll.
pub async fn tell_probes(deps: &SecurityDataHookDeps, probes: &[Uuid], columns: &[DueColumn]) {
    let hints = ProbePendingWorkHints::new(deps.cache.clone());
    for probe in probes {
        for column in columns {
            hints
                .record_poll_outcome(&probe.to_string(), column.feature(), true, None)
                .await;
        }
    }
}
