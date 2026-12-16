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

use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, DeleteBy, InteractionProps, PgService};
use serde_json::{json, Map};
use uuid::Uuid;

use self::KeptOn::{BillingOnly, EveryInstall};
use self::WindowDays::{Days, ServerEmailLog, SourceMapContent, SourceMaps};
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
const CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 3;
/// ... and everywhere else.
const SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 30;
/// `SOURCE_MAP_RETENTION_DAYS` when the setting gives none.
const DEFAULT_SOURCE_MAP_RETENTION_DAYS: i64 = 90;

/// The shortest notification log length a master admin can set (`NOTIFICATION_LOG_RETENTION`).
const MIN_NOTIFICATION_LOG_RETENTION_DAYS: i64 = 7;
/// The shortest run log length (`RUN_LOG_RETENTION`).
const MIN_RUN_LOG_RETENTION_DAYS: i64 = 90;
/// The shortest AI history length (`AI_HISTORY_RETENTION`).
const MIN_AI_HISTORY_RETENTION_DAYS: i64 = 30;
/// The shortest monitor status history length (`MONITOR_STATUS_HISTORY_RETENTION`).
const MIN_MONITOR_STATUS_HISTORY_RETENTION_DAYS: i64 = 400;

/// How long the installation's health history and the changes made to it are kept (Node's
/// `INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS` and `INSTANCE_CHANGE_RETENTION_IN_DAYS`).
const INSTALLATION_HEALTH_HISTORY_RETENTION_DAYS: i64 = 90;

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

const fn own(table: &'static str, column: &'static str, days: WindowDays, on: KeptOn) -> OwnWindow {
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
const AI_RUN_PURGED_BY_AGE: &str = concat!(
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
    fn resolve(self, settings: &WindowSettings) -> i64 {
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
struct TablePurge {
    table: &'static str,
    /// SQL true for a row due, `$1` being the batch's cutoff and `$3` the oldest moment of the
    /// history a status timeline keeps in full, when [`Self::reads_history_from`].
    condition: String,
    /// The days before now a row's column must be, for the row to be due.
    days: i64,
    reads_history_from: bool,
}

impl TablePurge {
    /// The rows of `table` soft deleted more than [`SOFT_DELETED_ROWS_RETENTION_IN_DAYS`] ago.
    fn soft_deleted(table: &'static str) -> Self {
        Self {
            table,
            condition: format!(r#""{table}"."deletedAt" < $1"#),
            days: SOFT_DELETED_ROWS_RETENTION_IN_DAYS,
            reads_history_from: false,
        }
    }

    /// The rows of `table` older than `window`: those of them the table lets the purge take, and
    /// none a delete by query of it leaves.
    fn older_than(table: &'static str, window: Window) -> Self {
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
async fn purge_batch(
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
    let Some(table) = find_table(purge.table) else {
        // A table the schema names otherwise (#14704) has no service to delete through: its
        // rows go in one statement, as Node's fast path for a table with nothing to let go of
        // took them.
        let sql = format!(r#"DELETE FROM "{}" WHERE "_id" = ANY($1)"#, purge.table);
        return sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&ids)
            .execute(pool)
            .await
            .map(|done| done.rows_affected())
            .map_err(|err| err.to_string());
    };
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
    fn list_purged_tables(&self) -> String {
        self.purged_tables
            .iter()
            .map(|(table, purged)| format!("{table}: {purged}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The end of the run's log line: the tables, the failures, what was left.
    fn tail(&self) -> String {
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
    fn is_worth_a_line(&self) -> bool {
        self.purged > 0 || self.failed_tables > 0 || self.is_cut_short
    }

    /// Ends the run as partly failed when a table failed, once every other table was worked on:
    /// a table that keeps failing would fill its disk unseen (#12930).
    fn report(&self, report: &CronRunReport) {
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
async fn walk(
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
fn log_summary(summary: &PurgeSummary, line: &str) {
    if summary.failed_tables > 0 {
        tracing::error!("{line}");
    } else {
        tracing::info!("{line}");
    }
}

/// `SOURCE_MAP_RETENTION_DAYS`: how long a release's source maps are kept, 90 days unless the
/// setting says another number of at least one.
fn source_map_retention_days(deps: &ExecutorDeps) -> i64 {
    deps.env
        .get_non_empty("SOURCE_MAP_RETENTION_DAYS")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|&days| days >= 1)
        .unwrap_or(DEFAULT_SOURCE_MAP_RETENTION_DAYS)
}

/// Drops the installation's health history and the changes made to it older than they are kept
/// (Node's `pruneInstallationHealthHistory`, which `InstanceHealth:RecordFindings` ran): the
/// checks, the findings' periods once closed, and the changes. Returns how many rows went.
async fn prune_installation_health_history(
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

/// Every table a service of Node's service list writes (`Common/Server/Services/Index.ts`),
/// in the list's order: the tables the daily purges take, in the order they take them.
pub const SERVICE_TABLES: [&str; 635] = [
    "OnCallDutyPolicyTimeLog",
    "OnCallDutyPolicyOwnerRule",
    "OnCallDutyPolicyOwnerUser",
    "OnCallDutyPolicyOwnerTeam",
    "OnCallDutyPolicyLabelRule",
    "OnCallDutyPolicyFeed",
    "AcmeCertificate",
    "DeletedProject",
    "PromoCode",
    "EnterpriseLicense",
    "EnterpriseLicenseInstance",
    "EnterpriseLicenseAccessLink",
    "EnterpriseLicenseActivity",
    "OpenSourceDeployment",
    "MarketplaceSubscription",
    "MarketplaceUsageReport",
    "MarketplaceCharge",
    "VercelMarketplaceInstallation",
    "VercelMarketplaceConnection",
    "Reseller",
    "ResellerPlan",
    "RecommendationDismissal",
    "ApiKeyPermission",
    "ApiKeyCustomRole",
    "ApiKey",
    "BillingInvoice",
    "BillingPaymentMethod",
    "CallLog",
    "DataMigrations",
    "MigrationFailure",
    "MigrationRun",
    "ClickhouseSchemaSync",
    "InstanceHealthLog",
    "InstanceCapacitySample",
    "InstanceHealthFindingPeriod",
    "InstanceHealthCheckRun",
    "InstanceChangeEvent",
    "ServerEmailLog",
    "ProductFeedback",
    "InstanceReceivingPeriod",
    "InstanceIngestLossPeriod",
    "InstanceTokenSigningKey",
    "InstanceSamlSigningKey",
    "InstanceVapidKey",
    "InstanceEncryptionKeyCheck",
    "Domain",
    "EmailLog",
    "EmailVerificationToken",
    "File",
    "ShownImage",
    "IncidentCustomField",
    "IncidentOnCallRule",
    "IncidentOnCallRuleOwningTeam",
    "IncidentPrivacyRule",
    "IncidentPostmortemTemplate",
    "IncidentPostmortemStatus",
    "IncidentNoteTemplate",
    "IncidentLabelRule",
    "IncidentGroupingRule",
    "IncidentTemplate",
    "IncidentTemplateOwnerTeam",
    "IncidentTemplateOwnerUser",
    "Form",
    "FormSubmission",
    "FormSubmissionFollower",
    "FormSubmissionMessage",
    "FormDomain",
    "FormPrivateUser",
    "FormPrivateUserSession",
    "IncidentInternalNote",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemDocument",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "IncidentOwnerTeam",
    "IncidentOwnerRule",
    "IncidentOwnerRuleOwningTeam",
    "IncidentOwnerUser",
    "IncidentRole",
    "IncidentMember",
    "IncidentPublicNote",
    "Incident",
    "IncidentSeverity",
    "IncidentState",
    "IncidentStateTimeline",
    "IncidentFeed",
    "Label",
    "KubernetesCluster",
    "KubernetesClusterOwnerRule",
    "KubernetesClusterOwnerUser",
    "KubernetesClusterOwnerTeam",
    "KubernetesClusterLabelRule",
    "DockerHost",
    "DockerHostOwnerRule",
    "DockerHostOwnerUser",
    "DockerHostOwnerTeam",
    "DockerHostLabelRule",
    "NetworkDevice",
    "NetworkDeviceOwnerTeam",
    "NetworkDeviceOwnerUser",
    "NetworkDeviceOwnerRule",
    "NetworkDeviceLabelRule",
    "NetworkDeviceAutoImportRule",
    "NetworkDeviceOidTemplate",
    "NetworkDeviceRole",
    "NetworkAlertPolicy",
    "NetworkSnmpCredentialProfile",
    "NetworkDeviceDiscoveryScan",
    "NetworkDeviceDiagnostic",
    "PacketCapture",
    "NetworkInterface",
    "NetworkSite",
    "NetworkSiteOwnerTeam",
    "NetworkSiteOwnerUser",
    "NetworkSiteType",
    "NetworkEndpoint",
    "NetworkSiteStatusTimeline",
    "NetworkSiteLink",
    "NetworkDeviceLink",
    "NetworkDeviceLinkRule",
    "NetworkTopologySuppression",
    "NetworkSiteAssignmentRule",
    "NetworkDeviceNamingRule",
    "NetworkControllerConnection",
    "DeviceManagementConnection",
    "ManagedDevice",
    "ManagedDeviceApp",
    "NetworkAddressName",
    "PodmanHost",
    "PodmanHostOwnerRule",
    "PodmanHostOwnerUser",
    "PodmanHostOwnerTeam",
    "PodmanHostLabelRule",
    "ProxmoxCluster",
    "OpenStackCloud",
    "OpenStackCloudConnectionTest",
    "OpenStackProjectUsage",
    "OpenStackBudget",
    "OpenStackProjectNotice",
    "OpenStackProjectNoticeDelivery",
    "OpenStackCloudCheck",
    "DockerSwarmCluster",
    "CephCluster",
    "ProxmoxResource",
    "OpenStackResource",
    "DockerSwarmResource",
    "CephResource",
    "StorageArray",
    "StorageArrayResource",
    "StorageArrayConnection",
    "StorageArrayConnectionTest",
    "ProxmoxClusterLabelRule",
    "OpenStackCloudLabelRule",
    "DockerSwarmClusterLabelRule",
    "ProxmoxClusterOwnerRule",
    "OpenStackCloudOwnerRule",
    "DockerSwarmClusterOwnerRule",
    "ProxmoxClusterOwnerTeam",
    "OpenStackCloudOwnerTeam",
    "DockerSwarmClusterOwnerTeam",
    "ProxmoxClusterOwnerUser",
    "OpenStackCloudOwnerUser",
    "DockerSwarmClusterOwnerUser",
    "CephClusterLabelRule",
    "CephClusterOwnerRule",
    "CephClusterOwnerTeam",
    "CephClusterOwnerUser",
    "StorageArrayLabelRule",
    "StorageArrayOwnerRule",
    "StorageArrayOwnerTeam",
    "StorageArrayOwnerUser",
    "XcpNgPool",
    "XcpNgResource",
    "XcpNgPoolLabelRule",
    "XcpNgPoolOwnerRule",
    "XcpNgPoolOwnerTeam",
    "XcpNgPoolOwnerUser",
    "XcpNgConnection",
    "XcpNgConnectionTest",
    "HostCredentialProfile",
    "HostConnectionTest",
    "VMwareVCenter",
    "VMwareResource",
    "VMwareVCenterLabelRule",
    "VMwareHealthSetting",
    "VMwareHealthRuleOverride",
    "VMwareVCenterOwnerRule",
    "VMwareVCenterOwnerTeam",
    "VMwareVCenterOwnerUser",
    "VMwareVCenterConnectionTest",
    "DatabaseServer",
    "DatabaseServerEndpoint",
    "DatabaseServerLabelRule",
    "DatabaseServerOwnerRule",
    "DatabaseServerOwnerTeam",
    "DatabaseServerOwnerUser",
    "MessageQueue",
    "MessageQueueLabelRule",
    "MessageQueueOwnerRule",
    "MessageQueueOwnerTeam",
    "MessageQueueOwnerUser",
    "LlmLog",
    "LlmProvider",
    "DataSource",
    "MonitorCustomField",
    "MonitorLabelRule",
    "MonitorTemplate",
    "MonitorOwnerTeam",
    "MonitorOwnerRule",
    "MonitorOwnerUser",
    "MonitorProbe",
    "MonitorNetworkDevice",
    "Monitor",
    "MonitorStatus",
    "MonitorStatusTimeline",
    "MonitorSecret",
    "IncomingRequestSecret",
    "RunbookOwnerRule",
    "RunbookOwnerUser",
    "RunbookOwnerTeam",
    "RunbookLabelRule",
    "RunbookVariable",
    "AIInsight",
    "AIRunRecording",
    "AIRun",
    "AIConversation",
    "MonitorFeed",
    "KubernetesClusterFeed",
    "DockerHostFeed",
    "DockerSwarmClusterFeed",
    "CephClusterFeed",
    "StorageArrayFeed",
    "XcpNgPoolFeed",
    "DatabaseServerFeed",
    "PodmanHostFeed",
    "ProxmoxClusterFeed",
    "OpenStackCloudFeed",
    "VMwareVCenterFeed",
    "HostFeed",
    "CloudResourceFeed",
    "ServiceFeed",
    "ServiceAINote",
    "OnCallDutyPolicyCustomField",
    "OnCallDutyPolicyEscalationRule",
    "OnCallDutyPolicyEscalationRuleTeam",
    "OnCallDutyPolicyEscalationRuleUser",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "OnCallDutyPolicy",
    "OnCallDutyPolicyUserOverride",
    "Project",
    "ProjectSMTPConfig",
    "Probe",
    "ProbeOwnerTeam",
    "GlobalProbeSnmpTrapReport",
    "ProbeOwnerUser",
    "AIAgent",
    "AIAgentOwnerUser",
    "AIAgentOwnerTeam",
    "AIAgentTaskPullRequest",
    "ProjectSSO",
    "ProjectOIDC",
    "GlobalSSO",
    "GlobalOIDC",
    "GlobalSSOProject",
    "GlobalOIDCProject",
    "ScheduledMaintenanceCustomField",
    "ScheduledMaintenanceNoteTemplate",
    "ScheduledMaintenanceLabelRule",
    "ScheduledMaintenanceInternalNote",
    "ScheduledMaintenanceOwnerTeam",
    "ScheduledMaintenanceOwnerRule",
    "ScheduledMaintenanceOwnerUser",
    "ScheduledMaintenancePublicNote",
    "ScheduledMaintenance",
    "ScheduledMaintenanceState",
    "ScheduledMaintenanceStateTimeline",
    "ScheduledMaintenanceFeed",
    "ShortLink",
    "SmsLog",
    "WhatsAppLog",
    "TelegramLog",
    "StatusPageAnnouncement",
    "StatusPageLabelRule",
    "StatusPageAnnouncementTemplate",
    "StatusPageCustomField",
    "DashboardDomain",
    "DashboardOwnerRule",
    "DashboardOwnerUser",
    "DashboardOwnerTeam",
    "DashboardLabelRule",
    "Dashboard",
    "DashboardPlaylist",
    "DashboardPrivateUser",
    "DashboardPrivateUserSession",
    "StatusPageDomain",
    "StatusPageFooterLink",
    "StatusPageGroup",
    "StatusPageHeaderLink",
    "StatusPageOwnerTeam",
    "StatusPageOwnerRule",
    "StatusPageOwnerUser",
    "StatusPagePrivateUser",
    "StatusPagePrivateUserSession",
    "StatusPageResource",
    "StatusPageMonitorRule",
    "StatusPageMonitorGroupRule",
    "StatusPage",
    "StatusPageSSO",
    "StatusPageOIDC",
    "StatusPageSubscriber",
    "StatusPageSubscriberNotificationTemplate",
    "StatusPageSubscriberNotificationTemplateStatusPage",
    "StatusPageHistoryChartBarColorRule",
    "TeamMember",
    "TeamMemberCustomField",
    "TeamPermission",
    "CustomRole",
    "CustomRolePermission",
    "TeamCustomRole",
    "TeamComplianceSetting",
    "Team",
    "User",
    "UserSession",
    "UserProjectSsoConsent",
    "UserProjectSsoIdentity",
    "UserCall",
    "UserEmail",
    "UserNotificationRule",
    "UserNotificationSetting",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
    "UserSMS",
    "UserIncomingCallNumber",
    "UserWhatsApp",
    "UserTelegram",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserTotpAuth",
    "UserTwoFactorBackupCode",
    "UserWebAuthn",
    "WorkflowLog",
    "WorkflowOwnerRule",
    "WorkflowOwnerUser",
    "WorkflowOwnerTeam",
    "WorkflowLabelRule",
    "Workflow",
    "WorkflowVariable",
    "WorkflowVersion",
    "MonitorGroup",
    "MonitorGroupResource",
    "MonitorGroupOwnerUser",
    "MonitorGroupOwnerTeam",
    "OnCallDutyPolicySchedule",
    "OnCallDutyPolicyScheduleOwnerRule",
    "OnCallDutyPolicyScheduleOwnerUser",
    "OnCallDutyPolicyScheduleOwnerTeam",
    "OnCallDutyPolicyScheduleLabelRule",
    "OnCallDutyPolicyScheduleLayerUser",
    "UserOnCallCalendarFeed",
    "OnCallDutyPolicyScheduleCalendarFeed",
    "ProjectOnCallCalendarFeed",
    "ScheduledMaintenanceCalendarFeed",
    "ScheduledMaintenanceExternalCalendar",
    "ScheduledMaintenanceExternalCalendarEvent",
    "HolidayCalendar",
    "Holiday",
    "UserOnCallShiftReminder",
    "UserOnCallShiftReminderLog",
    "OnCallDutyPolicyScheduleLayer",
    "OnCallDutyPolicyEscalationRuleSchedule",
    "TelemetryUsageBilling",
    "ProjectCallSMSConfig",
    "ProjectUserProfile",
    "Service",
    "ServiceLabelRule",
    "ServiceOwnerTeam",
    "ServiceOwnerRule",
    "ServiceOwnerUser",
    "TelemetryException",
    "TelemetrySourceMap",
    "TelemetrySourceMapContent",
    "TelemetryDsym",
    "InventoryItem",
    "InventoryItemCustomField",
    "InventoryItemRelationship",
    "ServiceCustomField",
    "ScheduledMaintenanceTemplate",
    "ScheduledMaintenanceTemplateOwnerTeam",
    "ScheduledMaintenanceTemplateOwnerUser",
    "AlertState",
    "AlertOnCallRule",
    "AlertOnCallRuleOwningTeam",
    "AlertIncidentRule",
    "AlertPrivacyRule",
    "AlertLabelRule",
    "Alert",
    "AlertCustomField",
    "AlertStateTimeline",
    "AlertInternalNote",
    "AlertOwnerTeam",
    "AlertOwnerRule",
    "AlertOwnerUser",
    "AlertSeverity",
    "DetectionRule",
    "DetectionRuleException",
    "SecurityWatchlist",
    "SecurityWatchlistItem",
    "SecurityHunt",
    "SecurityHuntRun",
    "SecurityEventConnection",
    "SecurityEventConnectionRun",
    "SecurityEventDestination",
    "AuditLogExport",
    "BackupSetting",
    "BackupRun",
    "SecurityLogSource",
    "SecurityTelemetrySource",
    "ThreatIntelFeed",
    "SecurityCase",
    "SecurityCaseFeed",
    "SecurityCaseNote",
    "SecurityCaseTask",
    "SecurityCaseStepCheck",
    "SecurityCasePullRequest",
    "DataSecurityIssuePullRequest",
    "SecurityCaseAiAction",
    "SecurityCaseEvidence",
    "SecurityCasePriority",
    "SecurityCaseStatus",
    "SecurityCaseNoteTemplate",
    "SecurityCaseCustomField",
    "SecurityDetection",
    "SecurityPlaybook",
    "SecurityPlaybookRun",
    "DataBiConnection",
    "DataDashboard",
    "DataStore",
    "DataWarehouseJob",
    "DataStoreFinding",
    "DataStoreAccess",
    "DataSecurityIdentity",
    "DataStoreFeed",
    "DataStoreOwnerUser",
    "DataStoreOwnerTeam",
    "DataStoreOwnerRule",
    "DataStoreLabelRule",
    "DataSecurityFlow",
    "DataSecurityIssue",
    "DataSecurityIssueFeed",
    "DataSecurityIssueGroup",
    "DataSecurityAiProposal",
    "DataSecurityAiDecision",
    "DataSecurityScan",
    "DataSecurityCustomDataType",
    "DataSecurityCheckSetting",
    "DataSecurityComplianceSetting",
    "DataSecurityResidencyRule",
    "DataSecuritySetting",
    "DataAsset",
    "DataAssetFeed",
    "DataAssetUsage",
    "DataCheck",
    "DataPipeline",
    "DataPipelineRun",
    "DataProduct",
    "DataReconciliation",
    "DataIssueReport",
    "DataAssetOwnerUser",
    "DataAssetOwnerTeam",
    "DataAssetOwnerRule",
    "DataPipelineOwnerUser",
    "DataPipelineOwnerTeam",
    "DataPipelineOwnerRule",
    "DataAssetLabelRule",
    "DataObservabilitySetting",
    "DataAssetLineage",
    "DataAlert",
    "SecurityProtectedEntity",
    "SecurityUserErasureRequest",
    "SecurityBlock",
    "SecurityBlockEnforcement",
    "SecurityBlocklistFeed",
    "SecurityBlocklistFeedFetch",
    "SecurityEntityRisk",
    "SecurityEntityCriticality",
    "AlertNoteTemplate",
    "AlertFeed",
    "AlertEpisode",
    "AlertEpisodeOnCallRule",
    "AlertEpisodeOnCallRuleOwningTeam",
    "AlertEpisodePrivacyRule",
    "AlertEpisodeLabelRule",
    "AlertEpisodeFeed",
    "AlertEpisodeInternalNote",
    "AlertEpisodeMember",
    "AlertEpisodeOwnerTeam",
    "AlertEpisodeOwnerRule",
    "AlertEpisodeOwnerUser",
    "AlertEpisodeStateTimeline",
    "IncidentEpisode",
    "IncidentEpisodeOnCallRule",
    "IncidentEpisodeOnCallRuleOwningTeam",
    "IncidentEpisodePrivacyRule",
    "IncidentEpisodeLabelRule",
    "IncidentEpisodeFeed",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodeMember",
    "IncidentAlert",
    "IncidentEpisodeRoleMember",
    "IncidentEpisodeOwnerTeam",
    "IncidentEpisodeOwnerRule",
    "IncidentEpisodeOwnerUser",
    "IncidentEpisodeStateTimeline",
    "IncidentEpisodePublicNote",
    "AlertGroupingRule",
    "IncidentSlaRule",
    "IncidentMeasurement",
    "IncidentMeasurementValue",
    "AlertMeasurement",
    "AlertMeasurementValue",
    "ScheduledMaintenanceMeasurement",
    "ScheduledMaintenanceMeasurementValue",
    "IncidentSla",
    "ServiceLevelObjective",
    "ServiceLevelObjectiveBurnRateRule",
    "ServiceLevelObjectiveErrorBudgetPolicyTier",
    "LlmCostBudget",
    "LlmObservabilityConnection",
    "ExternalMcpServer",
    "ExternalMcpToolReadOnlyMark",
    "LlmModelPrice",
    "ServiceLevelObjectiveOwnerUser",
    "ServiceLevelObjectiveOwnerTeam",
    "ServiceLevelObjectiveMonitorRule",
    "ServiceLevelObjectiveFeed",
    "ServiceLevelObjectiveOwnerRule",
    "ServiceLevelObjectiveLabelRule",
    "IncidentReminderRule",
    "PublicNoteApprovalStep",
    "PublicNoteApprovalRequest",
    "AlertReminderRule",
    "ScheduledMaintenanceReminderRule",
    "TableView",
    "MonitorTest",
    "WorkspaceProjectAuthToken",
    "WorkspaceUserAuthToken",
    "WorkspaceSetting",
    "WorkspaceNotificationRule",
    "WorkspaceNotificationRuleOwningTeam",
    "VideoCallConnection",
    "IncidentVideoCall",
    "AlertVideoCall",
    "WorkspaceNotificationLog",
    "WorkspaceLiveMessage",
    "WorkspacePublicNoteApprovalMessage",
    "WorkspaceHomeChoice",
    "GuidedSetupRun",
    "OwnerNotificationDelivery",
    "WorkspaceNotificationSummary",
    "WorkspaceUserGroup",
    "ProjectSCIMLog",
    "ProjectSCIMUser",
    "StatusPageSCIMLog",
    "RumSessionReplayView",
    "RumApplicationLabelRule",
    "RumApplicationOwnerRule",
    "RumApplicationOwnerUser",
    "RumApplicationOwnerTeam",
    "RumSessionErasureRequest",
    "RumSessionPin",
    "CloudAccount",
    "CloudAccountFeed",
    "CloudBudget",
    "CloudCommitment",
    "CloudCostView",
    "CloudCostGroup",
    "CloudCostLineItem",
    "CloudRequiredTag",
    "CloudTagCoverageDay",
    "CloudTagFinding",
    "CloudTagSetting",
    "CloudCostRecommendation",
    "CloudCostSetting",
    "CloudCostReport",
    "CloudOffHoursSchedule",
    "CloudSavingsAction",
    "CloudConnection",
    "CloudResourceLabelRule",
    "CloudResourceOwnerRule",
    "CloudResourceOwnerTeam",
    "CloudResourceOwnerUser",
    "CodeRepository",
    "CodeRepositoryConnection",
    "CodeRepositoryMintedToken",
    "HostLabelRule",
    "HostOwnerRule",
    "HostOwnerTeam",
    "HostOwnerUser",
    "HostLogSession",
    "HostCollectorConfig",
    "HostCollectorConfigVersion",
    "IncomingCallPolicy",
    "IncomingCallPolicyPhoneNumber",
    "IncomingCallPolicyEscalationRule",
    "IncomingCallPolicyLabelRule",
    "IncomingCallPolicyOwnerRule",
    "IncomingCallPolicyOwnerTeam",
    "IncomingCallPolicyOwnerUser",
    "IncomingCallLog",
    "IoTFleetLabelRule",
    "IoTFleetOwnerRule",
    "IoTFleetOwnerTeam",
    "IoTFleetOwnerUser",
    "PushNotificationLog",
    "RunnerOwnerTeam",
    "RunnerOwnerUser",
    "TeamOwnerTeam",
    "TeamOwnerUser",
    "ServerlessFunctionLabelRule",
    "ServerlessFunctionOwnerRule",
    "ServerlessFunctionOwnerTeam",
    "ServerlessFunctionOwnerUser",
    "WebhookLog",
    "UserNotificationEmailRollupItem",
    "UserNotificationEmailRollupBatch",
    "UserNotificationEmailRollupSetting",
    "McpOAuthClient",
    "McpOAuthGrant",
    "McpOAuthToken",
    "SecurityAutomaticResponsePolicy",
    "TelemetryIngestionKey",
    "LogPipeline",
    "TracePipeline",
];

/// How long each table keeps its rows, by which column, and where (Node's
/// `hardDeleteItemsOlderThanInDays`, called in each service's constructor), in the order of
/// the service list.
pub const OWN_WINDOWS: [OwnWindow; 167] = [
    own(
        "OnCallDutyPolicyFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("CallLog", "createdAt", Days(3), BillingOnly),
    own("ServerEmailLog", "createdAt", ServerEmailLog, EveryInstall),
    // PRODUCT_FEEDBACK_RETENTION_IN_DAYS
    own("ProductFeedback", "createdAt", Days(365), EveryInstall),
    own("EmailLog", "createdAt", Days(3), BillingOnly),
    own(
        "IncidentOnCallRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentPrivacyRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("IncidentLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "IncidentGroupingRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "FormPrivateUserSession",
        "refreshTokenExpiresAt",
        Days(30),
        EveryInstall,
    ),
    own("IncidentOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("Incident", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "IncidentStateTimeline",
        "startsAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("IncidentFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "KubernetesClusterOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "KubernetesClusterLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DockerHostOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DockerHostLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "NetworkDeviceOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "NetworkDeviceLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    // NETWORK_DEVICE_DIAGNOSTIC_RETENTION_IN_DAYS
    own(
        "NetworkDeviceDiagnostic",
        "createdAt",
        Days(2),
        EveryInstall,
    ),
    own(
        "PodmanHostOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "PodmanHostLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "OpenStackCloudConnectionTest",
        "createdAt",
        Days(1),
        EveryInstall,
    ),
    own(
        "StorageArrayConnectionTest",
        "createdAt",
        Days(1),
        EveryInstall,
    ),
    own(
        "ProxmoxClusterLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "OpenStackCloudLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DockerSwarmClusterLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ProxmoxClusterOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "OpenStackCloudOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DockerSwarmClusterOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "CephClusterLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "CephClusterOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "StorageArrayLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "StorageArrayOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "XcpNgPoolLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "XcpNgPoolOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("XcpNgConnectionTest", "createdAt", Days(1), EveryInstall),
    own("HostConnectionTest", "createdAt", Days(1), EveryInstall),
    own(
        "VMwareVCenterLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "VMwareVCenterOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "VMwareVCenterConnectionTest",
        "createdAt",
        Days(1),
        EveryInstall,
    ),
    own(
        "DatabaseServerLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DatabaseServerOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "MessageQueueLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "MessageQueueOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    // LLM_LOG_CLOUD_RETENTION_IN_DAYS
    own("LlmLog", "createdAt", Days(30), BillingOnly),
    own("MonitorLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("MonitorOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("RunbookOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("RunbookLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    // INVESTIGATION_RECORDING_RETENTION_IN_DAYS
    own("AIRunRecording", "createdAt", Days(30), EveryInstall),
    // CLOUD_AI_HISTORY_RETENTION_IN_DAYS
    own("AIRun", "createdAt", Days(90), BillingOnly),
    // CLOUD_AI_HISTORY_RETENTION_IN_DAYS
    own("AIConversation", "createdAt", Days(90), BillingOnly),
    own("MonitorFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "KubernetesClusterFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("DockerHostFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "DockerSwarmClusterFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("CephClusterFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("StorageArrayFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("XcpNgPoolFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "DatabaseServerFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("PodmanHostFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "ProxmoxClusterFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "OpenStackCloudFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("VMwareVCenterFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("HostFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("CloudResourceFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("ServiceFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "OnCallDutyPolicyExecutionLog",
        "createdAt",
        Days(30),
        BillingOnly,
    ),
    own(
        "ScheduledMaintenanceLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ScheduledMaintenanceOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ScheduledMaintenance",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ScheduledMaintenanceStateTimeline",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ScheduledMaintenanceFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("ShortLink", "createdAt", Days(3), BillingOnly),
    own("SmsLog", "createdAt", Days(3), BillingOnly),
    own("WhatsAppLog", "createdAt", Days(3), BillingOnly),
    own("TelegramLog", "createdAt", Days(3), BillingOnly),
    own(
        "StatusPageLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DashboardOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DashboardLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DashboardPrivateUserSession",
        "refreshTokenExpiresAt",
        Days(30),
        EveryInstall,
    ),
    own(
        "StatusPageOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "StatusPagePrivateUserSession",
        "refreshTokenExpiresAt",
        Days(30),
        EveryInstall,
    ),
    own(
        "UserSession",
        "refreshTokenExpiresAt",
        Days(30),
        EveryInstall,
    ),
    own("UserOnCallLog", "createdAt", Days(30), BillingOnly),
    own("WorkflowLog", "createdAt", Days(30), BillingOnly),
    own("WorkflowOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("WorkflowLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("ServiceLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("ServiceOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("TelemetrySourceMap", "createdAt", SourceMaps, EveryInstall),
    own(
        "TelemetrySourceMapContent",
        "updatedAt",
        SourceMapContent,
        EveryInstall,
    ),
    // DSYM_RETENTION_DAYS
    own("TelemetryDsym", "createdAt", Days(400), EveryInstall),
    own("AlertOnCallRule", "createdAt", Days(3 * 365), BillingOnly),
    own("AlertIncidentRule", "createdAt", Days(3 * 365), BillingOnly),
    own("AlertPrivacyRule", "createdAt", Days(3 * 365), BillingOnly),
    own("AlertLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("Alert", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "AlertStateTimeline",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("AlertOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    // SECURITY_HUNT_RUN_RETENTION_IN_DAYS
    own("SecurityHuntRun", "createdAt", Days(90), EveryInstall),
    // SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS
    own(
        "SecurityEventConnectionRun",
        "createdAt",
        Days(30),
        EveryInstall,
    ),
    own("SecurityCaseFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("DataStoreFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "DataStoreOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DataStoreLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DataSecurityIssueFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DataSecurityAiDecision",
        "createdAt",
        Days(365),
        BillingOnly,
    ),
    // DATA_SECURITY_SCAN_RETENTION_IN_DAYS
    own("DataSecurityScan", "createdAt", Days(90), EveryInstall),
    own("DataAssetFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("DataPipelineRun", "createdAt", Days(90), BillingOnly),
    own(
        "DataAssetOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DataPipelineOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "DataAssetLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("AlertFeed", "createdAt", Days(3 * 365), BillingOnly),
    own("AlertEpisode", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "AlertEpisodeOnCallRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "AlertEpisodePrivacyRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "AlertEpisodeLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("AlertEpisodeFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "AlertEpisodeMember",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "AlertEpisodeOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "AlertEpisodeStateTimeline",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("IncidentEpisode", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "IncidentEpisodeOnCallRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentEpisodePrivacyRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentEpisodeLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentEpisodeFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentEpisodeMember",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("IncidentAlert", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "IncidentEpisodeOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentEpisodeStateTimeline",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("AlertGroupingRule", "createdAt", Days(3 * 365), BillingOnly),
    own("IncidentSlaRule", "createdAt", Days(3 * 365), BillingOnly),
    own("IncidentSla", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "ServiceLevelObjectiveFeed",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "IncidentReminderRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("AlertReminderRule", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "ScheduledMaintenanceReminderRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("MonitorTest", "createdAt", Days(2), EveryInstall),
    own(
        "WorkspaceNotificationLog",
        "createdAt",
        Days(3),
        BillingOnly,
    ),
    // WORKSPACE_LIVE_MESSAGE_RETENTION_IN_DAYS
    own("WorkspaceLiveMessage", "createdAt", Days(90), BillingOnly),
    // GUIDED_SETUP_RUN_ABANDONED_AFTER_DAYS
    own("GuidedSetupRun", "updatedAt", Days(30), EveryInstall),
    // OWNER_NOTIFICATION_DELIVERY_RETENTION_IN_DAYS
    own(
        "OwnerNotificationDelivery",
        "createdAt",
        Days(7),
        EveryInstall,
    ),
    own("ProjectSCIMLog", "createdAt", Days(3), EveryInstall),
    own("StatusPageSCIMLog", "createdAt", Days(3), EveryInstall),
    own(
        "RumApplicationLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "RumApplicationOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("CloudAccountFeed", "createdAt", Days(3 * 365), BillingOnly),
    own(
        "CloudResourceLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "CloudResourceOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    // CODE_REPOSITORY_MINTED_TOKEN_RETENTION_IN_DAYS
    own(
        "CodeRepositoryMintedToken",
        "createdAt",
        Days(30),
        EveryInstall,
    ),
    own("HostLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("HostOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("IoTFleetLabelRule", "createdAt", Days(3 * 365), BillingOnly),
    own("IoTFleetOwnerRule", "createdAt", Days(3 * 365), BillingOnly),
    own("PushNotificationLog", "createdAt", Days(3), BillingOnly),
    own(
        "ServerlessFunctionLabelRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own(
        "ServerlessFunctionOwnerRule",
        "createdAt",
        Days(3 * 365),
        BillingOnly,
    ),
    own("WebhookLog", "createdAt", Days(3), BillingOnly),
    // ROLLUP_ITEM_RETENTION_DAYS
    own(
        "UserNotificationEmailRollupItem",
        "createdAt",
        Days(7),
        EveryInstall,
    ),
    // ROLLUP_BATCH_RETENTION_DAYS
    own(
        "UserNotificationEmailRollupBatch",
        "createdAt",
        Days(30),
        EveryInstall,
    ),
    // McpOAuthClientService.UNUSED_CLIENT_RETENTION_IN_DAYS
    own("McpOAuthClient", "lastUsedAt", Days(90), EveryInstall),
    // McpOAuthGrantService.EXPIRED_GRANT_RETENTION_IN_DAYS
    own("McpOAuthGrant", "expiresAt", Days(1), EveryInstall),
    // McpOAuthTokenService.EXPIRED_TOKEN_RETENTION_IN_DAYS
    own("McpOAuthToken", "expiresAt", Days(1), EveryInstall),
];

/// The log tables a self-hosted server keeps as long as its master admin sets for their kind
/// (Node's `serverLogRetention`), by the column their age is read from.
pub const LOG_TABLES: [(&str, LogKind, &str); 17] = [
    ("CallLog", LogKind::NotificationLogs, "createdAt"),
    ("EmailLog", LogKind::NotificationLogs, "createdAt"),
    ("LlmLog", LogKind::RunLogs, "createdAt"),
    (
        "MonitorStatusTimeline",
        LogKind::MonitorStatusHistory,
        "endsAt",
    ),
    ("AIRun", LogKind::AIHistory, "createdAt"),
    ("AIConversation", LogKind::AIHistory, "createdAt"),
    ("MonitorFeed", LogKind::MonitorStatusHistory, "createdAt"),
    (
        "OnCallDutyPolicyExecutionLog",
        LogKind::RunLogs,
        "createdAt",
    ),
    ("SmsLog", LogKind::NotificationLogs, "createdAt"),
    ("WhatsAppLog", LogKind::NotificationLogs, "createdAt"),
    ("TelegramLog", LogKind::NotificationLogs, "createdAt"),
    ("UserOnCallLog", LogKind::RunLogs, "createdAt"),
    ("WorkflowLog", LogKind::RunLogs, "createdAt"),
    ("DataPipelineRun", LogKind::RunLogs, "createdAt"),
    (
        "WorkspaceNotificationLog",
        LogKind::NotificationLogs,
        "createdAt",
    ),
    (
        "PushNotificationLog",
        LogKind::NotificationLogs,
        "createdAt",
    ),
    ("WebhookLog", LogKind::NotificationLogs, "createdAt"),
];
