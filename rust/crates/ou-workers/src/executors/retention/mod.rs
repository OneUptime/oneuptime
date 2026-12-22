//! The two daily purges of `HardDelete`, as Node's `SoftDeletedRowsPurge`, `OlderRowsPurge` and
//! `TablePurgeWalk` (`Common/Server/Utils/Retention`) made them:
//!
//! - `HardDelete:HardDeleteItemsInDatabase` deletes for good the rows soft deleted more than
//!   [`SOFT_DELETED_ROWS_RETENTION_IN_DAYS`] days ago (#6528): every table's where billing is
//!   on (OneUptime Cloud), and elsewhere only those OneUptime soft deletes on its own, on a
//!   schedule - the discovered devices the hourly age-out removes ([`SOFT_DELETED_ON_EVERY_INSTALL`]).
//!   Never a table whose service refuses deletes ([`DO_NOT_ALLOW_DELETE`]).
//! - `HardDelete:HardDeleteOlderItemsInDatabase` deletes for good the rows older than their
//!   table keeps them (#8894): each service's own window ([`OWN_WINDOWS`], most only where
//!   billing is on); where billing is off, the notification and run logs and OneUptime AI's
//!   history as long as the server's master admin set (#12202, #12205); and on every install,
//!   the monitors' status history once a length is picked for it (#12211).
//!
//! # Which tables, in which order
//!
//! Node's own: the tables of its service list (`Common/Server/Services/Index.ts`), in its order
//! ([`SERVICE_TABLES`]), with what each service said of its rows. A table that is in the schema
//! but not in that list - the server's own settings among them - is never purged.
//!
//! # How a batch goes
//!
//! A table's rows due go [`PURGE_BATCH_SIZE`] at a time, from the first one due (no order), until
//! a batch removes nothing. A batch's rows are chosen as Node's query chose them: the age, the
//! rows the table lets the purge take (Node's `getRowsPurgedByAge`, [`rows_purged_by_age`]) and,
//! for a state timeline, the rows a delete by query never takes (Node's
//! `keepRowsOnDeleteByQuery`, [`ROWS_KEPT`]), left out before the batch is counted, so a table
//! whose first rows always stay still reaches every row it may take. They are then deleted for
//! good by the records' service ([`PgService::hard_delete_by`], hooks and all), as Node's
//! `hardDeleteBy` deleted them, as OneUptime: the database's `ON DELETE` rules take what the rows
//! carry, the service lets go of what they showed and held (published images, attached and
//! custom field files), and nobody is notified. A hard delete finds the rows soft deleted before
//! too (`DeleteBy::finds_deleted_rows`).
//!
//! # How much, how often
//!
//! Daily. A run spends at most [`PURGE_TIME_BUDGET`] draining backlogs; once that is spent, each
//! table left still gets one batch, so no table waits behind another's backlog, and what is left
//! goes the next day. The job's deadline - its time limit, or a lost lock - stops the run before
//! its next batch. A table whose purge fails is logged and tried again the next day; the others
//! go on, and the run ends as partly failed.

mod tables;

pub use tables::*;

use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, DeleteBy, InteractionProps, PgService};
use serde_json::{json, Map};
use uuid::Uuid;

use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::ExecutorDeps;

/// How long a soft-deleted row is kept before it is deleted for good (Node's
/// `SOFT_DELETED_ROWS_RETENTION_IN_DAYS`).
pub const SOFT_DELETED_ROWS_RETENTION_IN_DAYS: i64 = 30;

/// Rows one statement deletes, at most (Node's `SOFT_DELETED_ROWS_PURGE_BATCH_SIZE` and
/// `OLDER_ROWS_PURGE_BATCH_SIZE`).
pub const PURGE_BATCH_SIZE: u32 = 1000;

/// What a run may spend draining backlogs (Node's `SOFT_DELETED_ROWS_PURGE_TIME_BUDGET_MS` and
/// `OLDER_ROWS_PURGE_TIME_BUDGET_MS`). Once it is spent, each table left gets one batch; the
/// jobs' time limit is ten minutes longer, so those batches, and the one in flight, finish.
pub const PURGE_TIME_BUDGET: Duration = Duration::from_secs(20 * 60);

/// How far back a status timeline keeps every row in effect (Node's `KEPT_STATUS_HISTORY_DAYS`):
/// the longest history a status page, a monitor's overview or a network site's page draws.
pub const KEPT_STATUS_HISTORY_DAYS: i64 = 90;

/// `getServerEmailLogRetentionInDays`: how long the emails the server sends its own people are
/// logged, where billing is on.
pub(super) const CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 3;
/// ... and everywhere else.
pub(super) const SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 30;
/// `SOURCE_MAP_RETENTION_DAYS` when the setting gives none.
pub(super) const DEFAULT_SOURCE_MAP_RETENTION_DAYS: i64 = 90;

/// The shortest notification log length a master admin can set (`NOTIFICATION_LOG_RETENTION`).
pub(super) const MIN_NOTIFICATION_LOG_RETENTION_DAYS: i64 = 7;
/// The shortest run log length (`RUN_LOG_RETENTION`).
pub(super) const MIN_RUN_LOG_RETENTION_DAYS: i64 = 90;
/// The shortest AI history length (`AI_HISTORY_RETENTION`).
pub(super) const MIN_AI_HISTORY_RETENTION_DAYS: i64 = 30;
/// The shortest monitor status history length (`MONITOR_STATUS_HISTORY_RETENTION`).
pub(super) const MIN_MONITOR_STATUS_HISTORY_RETENTION_DAYS: i64 = 400;

/// How long the installation's health history and the changes made to it are kept (Node's
/// `INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS` and `INSTANCE_CHANGE_RETENTION_IN_DAYS`).
pub(super) const INSTALLATION_HEALTH_HISTORY_RETENTION_DAYS: i64 = 90;

/// Where a table keeps its rows for its own window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptOn {
    /// Only where billing is on: Node's service set its window inside `if (IsBillingEnabled)`.
    BillingOnly,
    /// On every installation.
    EveryInstall,
}

/// How many days a table's own window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowDays {
    /// A number of days.
    Days(i64),
    /// `getServerEmailLogRetentionInDays`: 3 where billing is on, 30 elsewhere.
    ServerEmailLog,
    /// `SOURCE_MAP_RETENTION_DAYS`, the setting (90 by default).
    SourceMaps,
    /// `SOURCE_MAP_CONTENT_RETENTION_DAYS`: a day longer than the maps that name the content.
    SourceMapContent,
}

/// How long a table keeps its rows, by which column, and where (Node's
/// `hardDeleteItemsOlderThanInDays`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnWindow {
    /// The table.
    pub table: &'static str,
    /// The column a row's age is read from.
    pub column: &'static str,
    /// For how many days a row is kept.
    pub days: WindowDays,
    /// Where.
    pub on: KeptOn,
}

pub(super) const fn own(
    table: &'static str,
    column: &'static str,
    days: WindowDays,
    on: KeptOn,
) -> OwnWindow {
    OwnWindow {
        table,
        column,
        days,
        on,
    }
}

/// A kind of log whose length a self-hosted server's master admin sets (Node's
/// `LogRetentionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    /// Email, SMS, call, push, WhatsApp, Telegram, webhook and chat notification logs.
    NotificationLogs,
    /// Workflow, on-call, data pipeline and LLM run logs.
    RunLogs,
    /// OneUptime AI's runs and chats.
    AIHistory,
    /// The monitors' status history: the one kind every installation follows, OneUptime Cloud
    /// included (`LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION`).
    MonitorStatusHistory,
}

/// A state timeline's rows a delete by query never takes (Node's `ROWS_KEPT_ON_DELETE_BY_QUERY`):
/// each record's current row and, for a status timeline, every row that still covers part of the
/// last [`KEPT_STATUS_HISTORY_DAYS`] days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowsKept {
    /// The timeline's table.
    pub table: &'static str,
    /// The column naming the record each row is a state of.
    pub parent_column: &'static str,
    /// Whether every row covering part of the last [`KEPT_STATUS_HISTORY_DAYS`] days stays too.
    pub keeps_history_in_effect: bool,
}

/// Every state timeline, and what a delete by query of it leaves.
pub const ROWS_KEPT: [RowsKept; 7] = [
    RowsKept {
        table: "MonitorStatusTimeline",
        parent_column: "monitorId",
        keeps_history_in_effect: true,
    },
    RowsKept {
        table: "NetworkSiteStatusTimeline",
        parent_column: "siteId",
        keeps_history_in_effect: true,
    },
    RowsKept {
        table: "IncidentStateTimeline",
        parent_column: "incidentId",
        keeps_history_in_effect: false,
    },
    RowsKept {
        table: "AlertStateTimeline",
        parent_column: "alertId",
        keeps_history_in_effect: false,
    },
    RowsKept {
        table: "ScheduledMaintenanceStateTimeline",
        parent_column: "scheduledMaintenanceId",
        keeps_history_in_effect: false,
    },
    RowsKept {
        table: "IncidentEpisodeStateTimeline",
        parent_column: "incidentEpisodeId",
        keeps_history_in_effect: false,
    },
    RowsKept {
        table: "AlertEpisodeStateTimeline",
        parent_column: "alertEpisodeId",
        keeps_history_in_effect: false,
    },
];

/// The tables whose service refuses deletes (Node's `doNotAllowDelete`): their rows soft deleted
/// long ago stay.
pub const DO_NOT_ALLOW_DELETE: [&str; 1] = ["BillingInvoice"];

/// The tables whose rows OneUptime soft deletes on its own, on a schedule (Node's
/// `purgesSoftDeletedRowsOnEveryInstall`): their rows soft deleted long ago are deleted for good
/// on every installation, not only where billing is on.
pub const SOFT_DELETED_ON_EVERY_INSTALL: [&str; 1] = ["NetworkEndpoint"];

/// The rows of a table the purge by age may take, as SQL true for one that may go (Node's
/// `getRowsPurgedByAge`), `$1` being the batch's cutoff: `None` for a table whose rows due all
/// may go. A table that holds rows still in flight names those no longer in flight - a workflow
/// run waiting on a Sleep, an on-call run still paging - and one whose rows go together leaves a
/// row whose companions are not due yet: a Code task's turns, a chat's runs (#12205). Only the
/// purge by age is narrowed: a delete somebody asks for takes what it names.
pub fn rows_purged_by_age(table: &str) -> Option<&'static str> {
    match table {
        // `WORKFLOW_RUN_IN_FLIGHT_STATUSES`
        "WorkflowLog" => Some(
            r#"("WorkflowLog"."workflowStatus" IS NULL OR "WorkflowLog"."workflowStatus" NOT IN ('Scheduled', 'Running', 'Waiting'))"#,
        ),
        // `ON_CALL_POLICY_RUN_IN_FLIGHT_STATUSES`
        "OnCallDutyPolicyExecutionLog" => Some(
            r#"("OnCallDutyPolicyExecutionLog"."status" IS NULL OR "OnCallDutyPolicyExecutionLog"."status" NOT IN ('Waiting', 'Scheduled', 'Started', 'Executing'))"#,
        ),
        // `SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES`
        "SecurityEventConnectionRun" => Some(
            r#"("SecurityEventConnectionRun"."status" IS NULL OR "SecurityEventConnectionRun"."status" NOT IN ('queued', 'running'))"#,
        ),
        // `getAIRunsPurgedByAge`: a run that is over, in no chat someone wrote in since the
        // cutoff, of a Code task none of whose turns is newer, still going, or has its pull
        // request open or its fix still checked in production.
        "AIRun" => Some(AI_RUN_PURGED_BY_AGE),
        // `getAIConversationsPurgedByAge`: a chat no one wrote in since, whose runs are gone.
        "AIConversation" => Some(
            r#"("AIConversation"."updatedAt" < $1 AND NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE "turn"."conversationId" = "AIConversation"."_id"))"#,
        ),
        _ => None,
    }
}

/// `getAIRunsPurgedByAge`, with `aiRunPurgeableSql`'s words.
pub(super) const AI_RUN_PURGED_BY_AGE: &str = concat!(
    r#"("AIRun"."status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')"#,
    r#" AND ("AIRun"."conversationId" IS NULL OR EXISTS (SELECT 1 FROM "AIConversation" "chat" WHERE "chat"."_id" = "AIRun"."conversationId" AND "chat"."updatedAt" < $1))"#,
    r#" AND NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE ("turn"."_id" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id") OR "turn"."codeTaskId" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id"))"#,
    r#" AND ("turn"."updatedAt" >= $1 OR "turn"."status" NOT IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')"#,
    r#" OR EXISTS (SELECT 1 FROM "AIAgentTaskPullRequest" "pullRequest" WHERE "pullRequest"."aiRunId" = "turn"."_id""#,
    r#" AND ("pullRequest"."pullRequestState" = 'open' OR "pullRequest"."productionStatus" IN ('AwaitingDeploy', 'Watching'))"#,
    r#" AND "pullRequest"."deletedAt" IS NULL))))"#,
);

/// SQL true for a row of `kept`'s timeline that a delete by query leaves (Node's
/// `StateTimelineRowsKept.sqlForRowKept`), the row's table going by its own name.
/// `history_from` names the bound oldest moment of the history a status timeline keeps in full.
pub fn row_kept_sql(kept: &RowsKept, history_from: &str) -> String {
    let table = kept.table;
    let parent = kept.parent_column;
    let row = format!(r#""{table}""#);
    let later = r#""rowKeptOnDeleteLater""#;
    // Postgres sorts an open row (no end) after every row that ends.
    let end_of =
        |alias: &str| format!(r#"COALESCE({alias}."endsAt", CAST('infinity' AS timestamptz))"#);
    // A live row of the same record that comes after this one, meeting `also_that` too.
    let a_later_row = |also_that: &str| {
        format!(
            r#"EXISTS (SELECT 1 FROM "{table}" AS {later} WHERE {later}."{parent}" = {row}."{parent}" AND {later}."deletedAt" IS NULL AND {later}."startsAt" >= {row}."startsAt" AND ({later}."startsAt", {later_end}, {later}."_id") > ({row}."startsAt", {row_end}, {row}."_id"){also_that})"#,
            later_end = end_of(later),
            row_end = end_of(&row),
        )
    };
    if !kept.keeps_history_in_effect {
        // The current row: none comes after it.
        return format!(r#"({row}."deletedAt" IS NULL AND NOT {})"#, a_later_row(""));
    }
    // A row that is over: a later row exists, and the row ended by the oldest moment kept - or,
    // open, the row after it started by then.
    let over = format!(
        r#"(CASE WHEN {row}."endsAt" IS NOT NULL THEN ({row}."endsAt" <= {history_from} AND {}) ELSE {} END)"#,
        a_later_row(""),
        a_later_row(&format!(r#" AND {later}."startsAt" <= {history_from}"#)),
    );
    format!(r#"({row}."deletedAt" IS NULL AND NOT {over})"#)
}

/// How long a self-hosted server keeps each kind of log, as its master admin set it in
/// `GlobalConfig` (Node's `ServerLogRetention.read`): a number of days, or `0` to keep every log
/// of the kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerLogRetentionLengths {
    /// `notificationLogRetentionInDays`.
    pub notification_logs_days: i64,
    /// `runLogRetentionInDays`.
    pub run_logs_days: i64,
    /// `aiHistoryRetentionInDays`.
    pub ai_history_days: i64,
    /// `monitorStatusHistoryRetentionInDays`.
    pub monitor_status_history_days: i64,
}

impl ServerLogRetentionLengths {
    /// The length a run follows for `kind` (Node's `ServerLogRetention.forPurge`): every kind's
    /// where billing is off; where it is on - OneUptime Cloud, which keeps its own windows for
    /// its logs - only the monitors' status history.
    pub fn for_purge(&self, kind: LogKind, is_billing_enabled: bool) -> i64 {
        match kind {
            LogKind::MonitorStatusHistory => self.monitor_status_history_days,
            _ if is_billing_enabled => 0,
            LogKind::NotificationLogs => self.notification_logs_days,
            LogKind::RunLogs => self.run_logs_days,
            LogKind::AIHistory => self.ai_history_days,
        }
    }
}

/// A length as `GlobalConfig` keeps it, read as Node's `readLogRetentionInDays` reads it: `0`
/// (keep every log) for none or anything not above `0`, and never shorter than the shortest
/// length the setting offers.
pub fn clamp_log_retention_days(raw: Option<i32>, min_days: i64) -> i64 {
    match raw {
        Some(value) if value > 0 => i64::from(value).max(min_days),
        _ => 0,
    }
}

/// Reads how long the server keeps its notification and run logs, AI history and monitor status
/// history (Node's `ServerLogRetention.read`). No settings yet - a server whose first start has
/// not made them - keeps every log.
pub async fn read_server_log_retention(
    pool: &sqlx::PgPool,
) -> Result<ServerLogRetentionLengths, sqlx::Error> {
    type Lengths = (Option<i32>, Option<i32>, Option<i32>, Option<i32>);
    let row: Option<Lengths> = sqlx::query_as(
        r#"SELECT "notificationLogRetentionInDays",
                  "runLogRetentionInDays",
                  "aiHistoryRetentionInDays",
                  "monitorStatusHistoryRetentionInDays"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    let Some((notifications, runs, ai, monitor_status)) = row else {
        return Ok(ServerLogRetentionLengths::default());
    };
    Ok(ServerLogRetentionLengths {
        notification_logs_days: clamp_log_retention_days(
            notifications,
            MIN_NOTIFICATION_LOG_RETENTION_DAYS,
        ),
        run_logs_days: clamp_log_retention_days(runs, MIN_RUN_LOG_RETENTION_DAYS),
        ai_history_days: clamp_log_retention_days(ai, MIN_AI_HISTORY_RETENTION_DAYS),
        monitor_status_history_days: clamp_log_retention_days(
            monitor_status,
            MIN_MONITOR_STATUS_HISTORY_RETENTION_DAYS,
        ),
    })
}

/// What a table's rows are deleted by: the column their age is read from, and the days they are
/// kept (Node's `OlderRowsPurgeWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The column.
    pub column: &'static str,
    /// The days, more than 0.
    pub days: i64,
}

/// What a run of the purge by age reads of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSettings {
    /// Whether the server bills its projects (Node's `IsBillingEnabled`).
    pub is_billing_enabled: bool,
    /// The server's lengths for its kinds of log, or `None` when they could not be read: only the
    /// tables' own windows are purged then.
    pub lengths: Option<ServerLogRetentionLengths>,
    /// `SOURCE_MAP_RETENTION_DAYS`.
    pub source_map_days: i64,
}

impl WindowDays {
    pub(super) fn resolve(self, settings: &WindowSettings) -> i64 {
        match self {
            WindowDays::Days(days) => days,
            WindowDays::ServerEmailLog if settings.is_billing_enabled => {
                CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS
            }
            WindowDays::ServerEmailLog => SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS,
            WindowDays::SourceMaps => settings.source_map_days,
            WindowDays::SourceMapContent => settings.source_map_days.saturating_add(1),
        }
    }
}

/// What `table` is purged by, or `None` when it keeps its rows (Node's `OlderRowsPurge.getWindow`):
/// its own window - where it applies, more than 0 days - or, for a log table with none, the
/// server's length for its kind of log, when more than 0. The monitors' status history length,
/// which every installation follows, shortens a window of the table's own by the same column
/// where it is the shorter: OneUptime Cloud's three years of a monitor's feed, set shorter. The
/// other kinds never do: where a table has a window of its own, it keeps it.
pub fn window_of(table: &str, settings: &WindowSettings) -> Option<Window> {
    let own_window = OWN_WINDOWS
        .iter()
        .find(|window| window.table == table)
        .filter(|window| settings.is_billing_enabled || window.on == KeptOn::EveryInstall)
        .map(|window| Window {
            column: window.column,
            days: window.days.resolve(settings),
        })
        .filter(|window| window.days > 0);
    let kind_of_log = LOG_TABLES
        .iter()
        .find(|(log_table, _, _)| *log_table == table);
    let server_window = kind_of_log.and_then(|&(_, kind, column)| {
        let days = settings
            .lengths?
            .for_purge(kind, settings.is_billing_enabled);
        (days > 0).then_some(Window { column, days })
    });
    if let (Some(own), Some(server), Some((_, LogKind::MonitorStatusHistory, _))) =
        (own_window, server_window, kind_of_log)
    {
        if server.column == own.column && server.days < own.days {
            return Some(server);
        }
    }
    own_window.or(server_window)
}

/// Whether this installation purges `table`'s rows soft deleted long ago (Node's
/// `SoftDeletedRowsPurge.isPurgedOnThisInstall`): every table's where billing is on, only those
/// whose rows OneUptime soft deletes on its own elsewhere, and never one whose service refuses
/// deletes.
pub fn purges_soft_deleted_rows_of(table: &str, is_billing_enabled: bool) -> bool {
    !DO_NOT_ALLOW_DELETE.contains(&table)
        && (is_billing_enabled || SOFT_DELETED_ON_EVERY_INSTALL.contains(&table))
}

/// One table's purge in a run: which rows a batch takes.
#[derive(Debug, Clone)]
pub(super) struct TablePurge {
    pub(super) table: &'static str,
    /// SQL true for a row due, `$1` being the batch's cutoff and `$3` the oldest moment of the
    /// history a status timeline keeps in full, when [`Self::reads_history_from`].
    pub(super) condition: String,
    /// The days before now a row's column must be, for the row to be due.
    pub(super) days: i64,
    pub(super) reads_history_from: bool,
}

impl TablePurge {
    /// The rows of `table` soft deleted more than [`SOFT_DELETED_ROWS_RETENTION_IN_DAYS`] ago.
    pub(super) fn soft_deleted(table: &'static str) -> Self {
        Self {
            table,
            condition: format!(r#""{table}"."deletedAt" < $1"#),
            days: SOFT_DELETED_ROWS_RETENTION_IN_DAYS,
            reads_history_from: false,
        }
    }

    /// The rows of `table` older than `window`: those of them the table lets the purge take, and
    /// none a delete by query of it leaves.
    pub(super) fn older_than(table: &'static str, window: Window) -> Self {
        let mut condition = format!(r#""{table}"."{}" < $1"#, window.column);
        if let Some(purged) = rows_purged_by_age(table) {
            condition.push_str(" AND ");
            condition.push_str(purged);
        }
        let kept = ROWS_KEPT.iter().find(|kept| kept.table == table);
        if let Some(kept) = kept {
            condition.push_str(" AND NOT ");
            condition.push_str(&row_kept_sql(kept, "$3"));
        }
        Self {
            table,
            condition,
            days: window.days,
            reads_history_from: kept.is_some_and(|kept| kept.keeps_history_in_effect),
        }
    }
}

/// One batch of a table: up to [`PURGE_BATCH_SIZE`] of its rows due, from the first one due,
/// deleted for good as OneUptime. How many went.
pub(super) async fn purge_batch(
    pool: &sqlx::PgPool,
    service: &PgService,
    purge: &TablePurge,
) -> Result<u64, String> {
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(purge.days);
    let select = format!(
        r#"SELECT "_id" FROM "{table}" WHERE {condition} LIMIT $2"#,
        table = purge.table,
        condition = purge.condition,
    );
    let mut query = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(select))
        .bind(cutoff)
        .bind(i64::from(PURGE_BATCH_SIZE));
    if purge.reads_history_from {
        query = query.bind(now - ChronoDuration::days(KEPT_STATUS_HISTORY_DAYS));
    }
    let ids = query.fetch_all(pool).await.map_err(|err| err.to_string())?;
    if ids.is_empty() {
        return Ok(0);
    }
    let table = find_table(purge.table)
        .ok_or_else(|| format!("{} is no table of the schema", purge.table))?;
    let mut rows = Map::new();
    rows.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    let mut delete_by = DeleteBy::new(rows, InteractionProps::root());
    delete_by.limit = u32::try_from(ids.len()).unwrap_or(PURGE_BATCH_SIZE);
    service
        .hard_delete_by(table, delete_by)
        .await
        .map_err(|err| err.to_string())
}

/// What a run of a purge did (Node's `TablePurgeSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurgeSummary {
    /// Tables the run worked on.
    pub tables: u64,
    /// Rows deleted for good.
    pub purged: u64,
    /// The tables rows were deleted from, and how many, in the order they were worked on.
    pub purged_tables: Vec<(&'static str, u64)>,
    /// Tables whose purge failed: logged, and tried again next run.
    pub failed_tables: u64,
    /// The first table's failure, in its own words.
    pub first_error: Option<String>,
    /// Rows due were left for the next run: out of time, or past the deadline.
    pub is_cut_short: bool,
}

impl PurgeSummary {
    /// The tables rows were deleted from, and how many, for the run's log line.
    pub(super) fn list_purged_tables(&self) -> String {
        self.purged_tables
            .iter()
            .map(|(table, purged)| format!("{table}: {purged}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The end of the run's log line: the tables, the failures, what was left.
    pub(super) fn tail(&self) -> String {
        let tables = self.list_purged_tables();
        let mut tail = String::new();
        if !tables.is_empty() {
            tail.push_str(&format!(" ({tables})"));
        }
        if self.failed_tables > 0 {
            tail.push_str(&format!(
                "; {} tables failed and are tried again next run",
                self.failed_tables
            ));
        }
        if self.is_cut_short {
            tail.push_str("; the rest wait for the next run");
        }
        tail
    }

    /// Whether the run says anything: it deleted rows, a table failed, or rows were left.
    pub(super) fn is_worth_a_line(&self) -> bool {
        self.purged > 0 || self.failed_tables > 0 || self.is_cut_short
    }

    /// Ends the run as partly failed when a table failed, once every other table was worked on:
    /// a table that keeps failing would fill its disk unseen (#12930).
    pub(super) fn report(&self, report: &CronRunReport) {
        report.partial(
            "tables",
            self.failed_tables,
            self.tables.saturating_sub(self.failed_tables),
            self.first_error.clone(),
        );
    }
}

/// The walk the daily purges share (Node's `TablePurgeWalk.run`): every table of `purges`, in
/// their order, each a batch at a time until a batch removes nothing - or, after a batch, so
/// every table gets one, until the run is out of `budget` or past `deadline`. Past the deadline,
/// the tables left wait for the next run. A table whose purge fails is handed to `on_failed`, and
/// the rest go on.
pub(super) async fn walk(
    pool: &sqlx::PgPool,
    service: &PgService,
    purges: &[TablePurge],
    deadline: &JobDeadline,
    budget: Duration,
    on_failed: impl Fn(&TablePurge, &str),
) -> PurgeSummary {
    let started_at = Instant::now();
    let is_out_of_time = || deadline.has_passed() || started_at.elapsed() >= budget;
    let mut summary = PurgeSummary::default();
    for purge in purges {
        if deadline.has_passed() {
            summary.is_cut_short = true;
            return summary;
        }
        summary.tables += 1;
        let mut purged = 0u64;
        let result = loop {
            match purge_batch(pool, service, purge).await {
                Ok(0) => break Ok(false),
                Ok(removed) => {
                    purged = purged.saturating_add(removed);
                    if is_out_of_time() {
                        break Ok(true);
                    }
                }
                Err(error) => break Err(error),
            }
        };
        // Rows already deleted before a failed batch went, and count.
        summary.purged = summary.purged.saturating_add(purged);
        if purged > 0 {
            summary.purged_tables.push((purge.table, purged));
        }
        match result {
            Ok(is_cut_short) => summary.is_cut_short |= is_cut_short,
            Err(error) => {
                summary.failed_tables += 1;
                on_failed(purge, &error);
                summary.first_error.get_or_insert(error);
            }
        }
    }
    summary
}

/// `HardDelete:HardDeleteItemsInDatabase`: deletes for good the rows soft deleted more than
/// [`SOFT_DELETED_ROWS_RETENTION_IN_DAYS`] days ago, in every table this installation purges
/// ([`purges_soft_deleted_rows_of`]), as far as [`PURGE_TIME_BUDGET`] and the deadline go.
pub async fn hard_delete_soft_deleted_items(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    purge_soft_deleted_rows(deps, deadline, report, PURGE_TIME_BUDGET).await
}

/// [`hard_delete_soft_deleted_items`] with a time budget of its own, for tests.
pub async fn purge_soft_deleted_rows(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
    budget: Duration,
) -> Result<u64, HandlerError> {
    let purges: Vec<TablePurge> = SERVICE_TABLES
        .iter()
        .copied()
        .filter(|table| purges_soft_deleted_rows_of(table, deps.billing_enabled))
        .map(TablePurge::soft_deleted)
        .collect();
    let summary = walk(&deps.pool, &deps.service, &purges, deadline, budget, |purge, error| {
        tracing::error!(
            table = purge.table,
            error = %error,
            "Soft-deleted rows: deleting the {} rows deleted more than {SOFT_DELETED_ROWS_RETENTION_IN_DAYS} days ago failed. They are tried again next run.",
            purge.table,
        );
    })
    .await;
    if summary.is_worth_a_line() {
        let line = format!(
            "Soft-deleted rows: deleted {} rows for good that were deleted more than {SOFT_DELETED_ROWS_RETENTION_IN_DAYS} days ago{}.",
            summary.purged,
            summary.tail(),
        );
        log_summary(&summary, &line);
    }
    summary.report(report);
    Ok(summary.purged)
}

/// `HardDelete:HardDeleteOlderItemsInDatabase`: deletes for good the rows older than their table
/// keeps them ([`window_of`]), in the order of the service list, as far as [`PURGE_TIME_BUDGET`]
/// and the deadline go; then the installation's health history older than it is kept.
pub async fn hard_delete_older_items(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    purge_older_rows(deps, deadline, report, PURGE_TIME_BUDGET).await
}

/// [`hard_delete_older_items`] with a time budget of its own, for tests.
pub async fn purge_older_rows(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
    budget: Duration,
) -> Result<u64, HandlerError> {
    // A read that fails leaves the run to the tables' own windows - no row is deleted by a
    // length that could not be read - and the next run reads it again.
    let lengths = match read_server_log_retention(&deps.pool).await {
        Ok(lengths) => Some(lengths),
        Err(error) => {
            tracing::error!(
                error = %error,
                "Retention: reading how long this server keeps its notification and run logs, AI history and monitor status history failed. They are kept this run."
            );
            None
        }
    };
    let settings = WindowSettings {
        is_billing_enabled: deps.billing_enabled,
        lengths,
        source_map_days: source_map_retention_days(deps),
    };
    let purges: Vec<TablePurge> = SERVICE_TABLES
        .iter()
        .copied()
        .filter_map(|table| {
            window_of(table, &settings).map(|window| TablePurge::older_than(table, window))
        })
        .collect();
    let summary = walk(&deps.pool, &deps.service, &purges, deadline, budget, |purge, error| {
        tracing::error!(
            table = purge.table,
            error = %error,
            "Retention: deleting the {} rows older than {} days failed. They are tried again next run.",
            purge.table,
            purge.days,
        );
    })
    .await;
    if summary.is_worth_a_line() {
        let line = format!(
            "Retention: deleted {} rows for good that were older than their table keeps them{}.",
            summary.purged,
            summary.tail(),
        );
        log_summary(&summary, &line);
    }
    summary.report(report);
    let history = prune_installation_health_history(&deps.pool, deadline, report).await;
    Ok(summary.purged.saturating_add(history))
}

/// A run's summary line: at error when a table failed, so it shows at the stock `LOG_LEVEL`, and
/// at info otherwise (#12930).
pub(super) fn log_summary(summary: &PurgeSummary, line: &str) {
    if summary.failed_tables > 0 {
        tracing::error!("{line}");
    } else {
        tracing::info!("{line}");
    }
}

/// `SOURCE_MAP_RETENTION_DAYS`: how long a release's source maps are kept, 90 days unless the
/// setting says another number of at least one.
pub(super) fn source_map_retention_days(deps: &ExecutorDeps) -> i64 {
    deps.env
        .get_non_empty("SOURCE_MAP_RETENTION_DAYS")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|&days| days >= 1)
        .unwrap_or(DEFAULT_SOURCE_MAP_RETENTION_DAYS)
}

/// Drops the installation's health history and the changes made to it older than they are kept
/// (Node's `pruneInstallationHealthHistory`, which `InstanceHealth:RecordFindings` ran): the
/// checks, the findings' periods once closed, and the changes. Returns how many rows went.
pub(super) async fn prune_installation_health_history(
    pool: &sqlx::PgPool,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> u64 {
    const PRUNES: [(&str, &str); 3] = [
        (
            "InstanceHealthFindingPeriod",
            r#""closedAt" IS NOT NULL AND "closedAt" < $1"#,
        ),
        ("InstanceHealthCheckRun", r#""checkedAt" < $1"#),
        ("InstanceChangeEvent", r#""occurredAt" < $1"#),
    ];
    let cutoff = Utc::now() - ChronoDuration::days(INSTALLATION_HEALTH_HISTORY_RETENTION_DAYS);
    let mut deleted = 0u64;
    for (table, condition) in PRUNES {
        if deadline.has_passed() {
            break;
        }
        let sql = format!(
            r#"DELETE FROM "{table}" WHERE "_id" IN (SELECT "_id" FROM "{table}" WHERE {condition} LIMIT $2)"#
        );
        loop {
            if deadline.has_passed() {
                break;
            }
            match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(cutoff)
                .bind(i64::from(PURGE_BATCH_SIZE))
                .execute(pool)
                .await
            {
                Ok(done) => {
                    let removed = done.rows_affected();
                    deleted = deleted.saturating_add(removed);
                    if removed < u64::from(PURGE_BATCH_SIZE) {
                        break;
                    }
                }
                Err(error) => {
                    tracing::error!(
                        table,
                        error = %error,
                        "Retention: pruning the installation's health history failed. It is tried again next run."
                    );
                    report.failed(format!("{table}: {error}"));
                    break;
                }
            }
        }
    }
    deleted
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::execution::{CronRunReport, DeadlineReason, JobDeadline};
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    #[tokio::test]
    async fn live_pg_retention_prunes_health_history_and_reads_source_map_env(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut env = EnvSource::new();
        env.set("SOURCE_MAP_RETENTION_DAYS", "45");
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(32)) as Arc<dyn CacheBackend>,
        )
        .with_env(env);
        assert_eq!(source_map_retention_days(&deps), 45);

        let old_ts = Utc::now() - ChronoDuration::days(120);
        sqlx::query(
            r#"INSERT INTO "InstanceHealthFindingPeriod"
               ("_id", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
                "clearedAt", "closedAt", "checkCount", "clearCheckCount", "worstFinding", "lastFinding", "version")
               VALUES ($1, 'old-k', 'old-k', 'fix', 'fix', $2, $2, $2, $2, 1, 1, '{"id":"old-k"}'::jsonb, '{"id":"old-k"}'::jsonb, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(old_ts)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "InstanceHealthCheckRun"
               ("_id", "checkedAt", "fixCount", "warnCount", "isComplete", "version")
               VALUES ($1, $2, 0, 0, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(old_ts)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "InstanceChangeEvent"
               ("_id", "occurredAt", "kind", "summary", "version")
               VALUES ($1, $2, 'config', 'old change', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(old_ts)
        .execute(&pool)
        .await?;

        let report = CronRunReport::new();
        let expired = JobDeadline::with_timeout(Duration::from_secs(60));
        expired.end(DeadlineReason::Timeout("expired".into()));
        assert_eq!(
            prune_installation_health_history(&pool, &expired, &report).await,
            0
        );

        let deleted = prune_installation_health_history(&pool, &JobDeadline::none(), &report).await;
        assert_eq!(deleted, 3);

        // Exercise log_summary both info & error paths.
        log_summary(&PurgeSummary::default(), "ok line");
        let err_sum = PurgeSummary {
            failed_tables: 1,
            ..PurgeSummary::default()
        };
        log_summary(&err_sum, "err line");
        Ok(())
    }
}
