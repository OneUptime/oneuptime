//! Data Observability's background work, as Node's
//! `Workers/Jobs/DataObservability` does it.
//!
//! The five-minute and fifteen-minute checks that turn what was collected
//! into the metrics its monitors read:
//!
//! - [`product_check`]: every data product against its SLA
//!   (`DataObservability:CheckDataProducts`);
//! - [`pipeline_schedule_check`]: every pipeline's schedule and circuit
//!   breaker (`DataObservability:CheckPipelineSchedules`);
//! - [`reconciliation_compare`]: every reconciliation's two sides
//!   (`DataObservability:CompareReconciliations`);
//! - [`bi_refresh_check`]: every Power BI dataset whose refresh failed
//!   (`DataObservability:CheckBiRefreshes`).
//!
//! Each writes its rows through a [`metric_rows::MetricRowsWriter`], with the
//! days the server keeps OneUptime's own metric rows
//! (`ou_db_pg::monitor_metric_retention`). What is found only once and ClickHouse does not take is
//! written later ([`owed_metrics`]).
//!
//! And the collection of each store's tables, with the checks due on it, on
//! OneUptime's own workers (`DataObservability:CollectDueStores`,
//! `DataObservability:CollectStore`): [`collection`] claims, queues and
//! collects, [`table_health`] reads the catalog, [`check_planner`] and
//! [`check_sql`] build the checks, [`table_health_ingest`] and
//! [`check_ingest`] write down what was found - no new table past a project's free ones where
//! watched tables are charged and it has no way to pay ([`watched_tables`]).
//!
//! A database OneUptime cannot reach is collected by a Database Agent beside it
//! ([`database_agents`]) or by a probe of the project ([`probe_collections`]), and recorded the
//! same.
//!
//! And what the product's pages ask of its databases, over HTTP: [`store_routes`] serves the
//! lists of [`stores`], the settings and changes of [`store_settings`], the [`overview`] and what
//! needs someone ([`attention`]) but for what people dismissed ([`issue_dismissals`]), within what
//! the caller may read ([`read_scope`]).

pub mod record_monitor;

pub mod alert_explanation;
pub mod alert_feedback;
pub mod alert_investigation;
pub mod asset_facts;
pub mod attention;
pub mod bi;
pub mod bi_lineage;
pub mod bi_refresh;
pub mod bi_refresh_check;
pub mod check_alerts;
pub mod check_apply;
mod check_condition;
pub mod check_from_sentence;
pub mod check_ingest;
pub mod check_manifest;
pub mod check_planner;
pub mod check_rules;
pub mod check_sql;
pub mod circuit_breaker;
pub mod collection;
pub mod data_type_catalog;
pub mod database_agent_state;
pub mod database_agents;
pub mod dataverse_tables;
pub mod engines;
pub mod event_monitor;
pub mod failing_rows;
pub mod issue_dismissals;
pub mod js;
pub mod lineage;
pub mod metric_rows;
pub mod mongo_checks;
pub mod overview;
pub mod owed_metrics;
pub mod own_reads;
pub mod personal_data_columns;
pub mod pipeline_schedule;
pub mod pipeline_schedule_check;
pub mod probe_collections;
pub mod product_badge;
pub mod product_check;
pub mod product_freshness;
pub mod product_sync;
pub mod read_scope;
pub mod reconciliation;
pub mod reconciliation_compare;
pub mod reconciliation_sync;
pub mod set_up_on_save;
pub mod spend_ingest;
pub mod staging_comparison;
pub mod storage_paths;
pub mod store_routes;
pub mod store_scanner;
pub mod store_settings;
pub mod stores;
pub mod table_answer;
pub mod table_health;
pub mod table_health_ingest;
pub mod table_reads;
pub mod table_usage;
pub mod table_usage_jobs;
pub mod table_usage_matching;
pub mod trace_job_discovery;
pub mod watched_tables;

/// The tables a database keeps refusing, remembered alike by the server and by a custom probe.
pub use ou_data_source_reader::skipped_tables;

use crate::data_observability::metric_rows::MetricWriteError;

/// Why a check stopped, or why one of its records could not be checked: the
/// database, or the metric rows' write.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CheckError(pub String);

impl From<sqlx::Error> for CheckError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<MetricWriteError> for CheckError {
    fn from(error: MetricWriteError) -> Self {
        Self(error.0)
    }
}
