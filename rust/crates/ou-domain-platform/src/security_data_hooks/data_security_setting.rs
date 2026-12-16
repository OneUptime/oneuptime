//! `DataSecuritySettingService`'s create and update hooks (Node's
//! `DataSecuritySettingService.ts` at `9d77202ce4e`): a project's Data Security settings, one
//! row. The scan limits are held to ranges a scan can honour - enough to find data, never
//! enough to read a store whole or hold a worker for an hour - and content scanning turned
//! back on makes the project's probe-scanned stores due at once, their probes told within
//! seconds rather than at their fallback poll.

use super::common::{id_of, now, select, table, SecurityDataHookDeps};
use super::data_rows::{any_of, root};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use ou_monitor::probe_extras::ProbePendingWorkHints;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A scan limit's range, and its name on the settings page (`DataSecurityLimitRange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataSecurityLimitRange {
    /// The column.
    pub column: &'static str,
    /// The least it may be.
    pub min: i64,
    /// The most it may be.
    pub max: i64,
    /// What the page calls it.
    pub label: &'static str,
}

/// The scan limits and their ranges, in Node's order (`DATA_SECURITY_LIMITS`).
pub const DATA_SECURITY_LIMITS: [DataSecurityLimitRange; 7] = [
    DataSecurityLimitRange {
        column: "maxObjectsPerScan",
        min: 10,
        max: 50_000,
        label: "Objects per scan",
    },
    DataSecurityLimitRange {
        column: "maxBytesPerObject",
        min: 1024,
        max: 4_194_304,
        label: "Bytes per object",
    },
    DataSecurityLimitRange {
        column: "maxBytesPerScan",
        min: 65_536,
        max: 1_073_741_824,
        label: "Bytes per scan",
    },
    DataSecurityLimitRange {
        column: "maxRowsPerTable",
        min: 10,
        max: 100_000,
        label: "Rows per table",
    },
    DataSecurityLimitRange {
        column: "maxTablesPerScan",
        min: 1,
        max: 5000,
        label: "Tables per scan",
    },
    DataSecurityLimitRange {
        column: "telemetrySampleSize",
        min: 10,
        max: 10_000,
        label: "Telemetry sample size",
    },
    DataSecurityLimitRange {
        column: "contentScanIntervalInHours",
        min: 1,
        max: 720,
        label: "Scan every (hours)",
    },
];

/// The probe work a store's content scan comes due for (`ProbePendingWorkFeature.DataSecurity`).
pub const DATA_SECURITY_PROBE_FEATURE: &str = "dataSecurity";

/// `checkLimits`: each limit the write sets is a whole number in its range.
pub fn check_limits(data: &PgRow) -> Result<(), DbError> {
    for range in &DATA_SECURITY_LIMITS {
        let in_range = |value: f64| {
            value.is_finite()
                && value.fract() == 0.0
                && value >= range.min as f64
                && value <= range.max as f64
        };
        match data.get(range.column) {
            None | Some(Value::Null) => {}
            Some(Value::Number(value)) if value.as_f64().is_some_and(in_range) => {}
            Some(_) => {
                return Err(DbError::BadData(format!(
                    "{} must be a whole number from {} to {}.",
                    range.label, range.min, range.max
                )))
            }
        }
    }
    Ok(())
}

/// `DataStoreService.makeDueNowForProjects` with `nextContentScanAt`: the content scans of
/// every probe-scanned store of the projects due now - a store due sooner keeps its time - and
/// the probes they are on, each once.
pub async fn make_content_scans_due_now(
    pool: &PgPool,
    project_ids: &[String],
    at: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    let ids: Vec<Uuid> = project_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"WITH "madeDue" AS (
               UPDATE "DataStore"
               SET "nextContentScanAt" = LEAST(COALESCE("nextContentScanAt", $2::timestamptz), $2::timestamptz)
               WHERE "projectId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND "scanProbeId" IS NOT NULL
               RETURNING "scanProbeId"
           )
           SELECT DISTINCT "scanProbeId"::text AS "probeId"
           FROM "madeDue"
           WHERE "scanProbeId" IS NOT NULL"#,
    )
    .bind(&ids)
    .bind(at)
    .fetch_all(pool)
    .await
}

/// `DataSecuritySettingService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecuritySettingHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecuritySettingHooks {
    /// The hooks, making stores due in `deps`'s database and telling their probes through its
    /// cache.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// The projects' probe stores due now, their probes told; never failing.
    async fn make_probe_stores_due(&self, project_ids: &[String]) {
        let what = "DataSecuritySettingService.onUpdateSuccess: could not make a project's probe stores due after content scanning was turned on; their probes pick them up within a quarter of an hour:";
        let Some(pool) = self.deps.postgres.as_ref() else {
            tracing::error!("{what} the database is not reachable from this process");
            return;
        };
        let probe_ids = match make_content_scans_due_now(pool, project_ids, now()).await {
            Ok(probe_ids) => probe_ids,
            Err(error) => {
                tracing::error!(error = %error, "{what}");
                return;
            }
        };
        // Each probe they are on is told within seconds, not at its fallback poll
        // (`ProbePendingWorkHints.markProbesPending`).
        let hints = ProbePendingWorkHints::new(self.deps.cache.clone());
        for probe_id in probe_ids.iter().filter(|id| Uuid::parse_str(id).is_ok()) {
            hints
                .record_poll_outcome(probe_id, DATA_SECURITY_PROBE_FEATURE, true, None)
                .await;
        }
    }
}

#[async_trait]
impl ModelHooks for DataSecuritySettingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_limits(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_limits(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }

    /// Content scanning turned back on: the projects' probe stores' content scans are due
    /// now. While it was off the probes' claims set those stores aside for up to a quarter of
    /// an hour at a time, and turning it on must not wait for that. The settings are saved
    /// already, so nothing here fails the save.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let turned_on =
            on_update.update_by.data.get("isContentScanEnabled") == Some(&Value::Bool(true));
        if updated_ids.is_empty() || !turned_on {
            return Ok(());
        }
        let settings = async {
            let query = Map::from_iter([("_id".to_string(), any_of(updated_ids))]);
            ctx.service
                .find_by(
                    table("DataSecuritySetting")?,
                    query,
                    Some(&select(&["_id", "projectId"])),
                    None,
                    0,
                    u32::try_from(updated_ids.len()).unwrap_or(u32::MAX),
                    &root(),
                    false,
                )
                .await
        }
        .await;
        match settings {
            Ok(settings) => {
                let project_ids: Vec<String> = settings
                    .rows
                    .iter()
                    .filter_map(|setting| id_of(setting, "projectId"))
                    .collect();
                self.make_probe_stores_due(&project_ids).await;
            }
            Err(error) => tracing::error!(
                error = %error,
                "DataSecuritySettingService.onUpdateSuccess: could not make a project's probe stores due after content scanning was turned on; their probes pick them up within a quarter of an hour:"
            ),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checked(column: &str, value: Value) -> Result<(), String> {
        let data = Map::from_iter([(column.to_string(), value)]);
        check_limits(&data).map_err(|error| match error {
            DbError::BadData(message) => message,
            other => other.to_string(),
        })
    }

    #[test]
    fn each_scan_limit_is_a_whole_number_in_its_range() {
        assert!(check_limits(&Map::new()).is_ok());
        for range in &DATA_SECURITY_LIMITS {
            assert!(checked(range.column, json!(range.min)).is_ok());
            assert!(checked(range.column, json!(range.max)).is_ok());
            assert!(checked(range.column, Value::Null).is_ok());
            let refused = format!(
                "{} must be a whole number from {} to {}.",
                range.label, range.min, range.max
            );
            for value in [
                json!(range.min - 1),
                json!(range.max + 1),
                json!(range.min as f64 + 0.5),
                json!(range.min.to_string()),
            ] {
                assert_eq!(checked(range.column, value), Err(refused.clone()));
            }
        }
        assert_eq!(
            checked("contentScanIntervalInHours", json!(721)),
            Err("Scan every (hours) must be a whole number from 1 to 720.".to_string())
        );
    }

    #[test]
    fn the_first_limit_out_of_range_in_node_order_is_the_one_named() {
        let data = Map::from_iter([
            ("telemetrySampleSize".to_string(), json!(1)),
            ("maxObjectsPerScan".to_string(), json!(1)),
        ]);
        assert!(matches!(
            check_limits(&data),
            Err(DbError::BadData(message)) if message.starts_with("Objects per scan")
        ));
    }
}
