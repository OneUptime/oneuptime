//! The hooks of a workspace summary (Node's `WorkspaceNotificationSummaryService`): one that could
//! never be sent is refused as it is written, and when it goes out next is worked out from its
//! schedule as it is made, as the schedule is changed and as it is switched on again.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceEventType;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, PgService,
    UpdateBy,
};
use ou_model_hooks::common::{row_after, select_of};
use ou_model_hooks::report_schedule::{self, ScheduleColumns};
use ou_model_hooks::workspace_conditions::check_conditions;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::workspace_summary_setup::{normalize_write, DEFAULT_LOOKBACK_DAYS};

const NEXT_SEND: &str = "nextSendAt";
const SUMMARY_TYPE: &str = "summaryType";
const FILTERS: &str = "filters";

/// The columns that say which records a summary includes, and by which conditions.
const INCLUDES: [&str; 2] = [SUMMARY_TYPE, FILTERS];

/// The columns of a stored summary that a change of it is judged by: when it goes out, and which
/// records it includes.
const STORED: [&str; 9] = [
    "_id",
    "projectId",
    SUMMARY_TYPE,
    FILTERS,
    "recurringInterval",
    "sendFirstReportAt",
    NEXT_SEND,
    "isEnabled",
    "timezone",
];

/// The hooks of `WorkspaceNotificationSummary`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WorkspaceNotificationSummaryHooks;

fn refuse(problem: Option<&'static str>) -> Result<(), DbError> {
    problem.map_or(Ok(()), |problem| Err(DbError::BadData(problem.to_owned())))
}

/// Refuses a summary whose conditions none of its records can match. `before` is the stored one
/// that is changed into it: what its conditions name already stays.
async fn check_records_included(
    service: &PgService,
    project_id: &str,
    summary: &mut PgRow,
    before: Option<&PgRow>,
) -> Result<(), DbError> {
    let kind = summary.get(SUMMARY_TYPE).and_then(Value::as_str);
    let kind = kind.and_then(WorkspaceEventType::from_value);
    // One without a type, or of a type there is not, is refused for that, as a record of any
    // table is.
    let (Some(kind), Some(filters)) = (kind, summary.get_mut(FILTERS)) else {
        return Ok(());
    };
    let before = before.and_then(|summary| summary.get(FILTERS));
    check_conditions(service, project_id, kind, filters, before).await
}

#[async_trait]
impl ModelHooks for WorkspaceNotificationSummaryHooks {
    /// What a summary is made without it gets: the last 7 days, every week, the first one at 9:00
    /// on the next Monday, on the clock of who makes it, and when that is next.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        refuse(normalize_write(&mut create_by.data))?;
        let project = create_by.data.get("projectId").and_then(relation_id::read);
        if let Some(project) = project.or_else(|| create_by.props.normalized_tenant_id()) {
            check_records_included(ctx.service, &project, &mut create_by.data, None).await?;
        }
        let data = &mut create_by.data;
        data.entry("numberOfDaysOfData")
            .or_insert_with(|| json!(DEFAULT_LOOKBACK_DAYS));
        refuse(report_schedule::write_problem(&ScheduleColumns::of(data)))?;
        let creators_zone = if report_schedule::to_timezone(data.get("timezone")).is_some() {
            None
        } else {
            let pool = ctx.service.primary_pool();
            report_schedule::creator_timezone(pool, &create_by.props).await?
        };
        let schedule = report_schedule::create_write(
            &ScheduleColumns::of(&create_by.data),
            Utc::now(),
            creators_zone.map(Value::String).as_ref(),
        );
        schedule.apply(&mut create_by.data);
        Ok(OnCreate::new(create_by))
    }

    /// The next send moves only with a schedule that really changes and with a summary that is
    /// switched on again, and never by a write that says when it is, which is the job's own.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        refuse(normalize_write(&mut update_by.data))?;
        let schedule = ScheduleColumns::of(&update_by.data);
        let reschedules = report_schedule::is_reschedule_write(&schedule);
        if reschedules {
            refuse(report_schedule::write_problem(&schedule))?;
        }
        let moves_next_send = reschedules && schedule.next_send_at.is_none();
        let is_written = |column: &&str| update_by.data.contains_key(*column);
        if !moves_next_send && !INCLUDES.iter().any(is_written) {
            return Ok(OnUpdate::new(update_by));
        }

        let summaries = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(&STORED))
            .await?;
        for stored in &summaries {
            let Some(mut summary) = row_after(stored, &update_by.data, &INCLUDES) else {
                continue;
            };
            if let Some(project) = stored.get("projectId").and_then(relation_id::read) {
                check_records_included(ctx.service, &project, &mut summary, Some(stored)).await?;
            }
            if let Some(filters) = update_by.data.get_mut(FILTERS) {
                *filters = summary.remove(FILTERS).unwrap_or_default();
            }
        }
        if moves_next_send {
            write_next_sends(&mut update_by, &summaries, Utc::now());
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Adds to an update of `summaries` when each of them goes out next, where the update moves that.
fn write_next_sends(update_by: &mut UpdateBy, summaries: &[PgRow], now: DateTime<Utc>) {
    let write = ScheduleColumns::of(&update_by.data);
    let next_sends: Vec<(Uuid, DateTime<Utc>)> = summaries
        .iter()
        .filter_map(|summary| {
            let id = summary.get("_id").and_then(relation_id::read)?;
            let stored = ScheduleColumns::of(summary);
            let next = report_schedule::update_write(&write, &stored, now).next_send_at?;
            Some((Uuid::parse_str(&id).ok()?, next))
        })
        .collect();
    let Some((_, first)) = next_sends.first() else {
        return;
    };
    if next_sends.len() == summaries.len() && next_sends.iter().all(|(_, next)| next == first) {
        let next = report_schedule::date_value(*first);
        update_by
            .server_set_columns
            .insert(NEXT_SEND.to_owned(), next);
        return;
    }
    // Several summaries, each with a schedule of its own.
    let each: String = next_sends
        .iter()
        .map(|(id, next)| {
            format!(
                " WHEN '{id}'::uuid THEN '{}'::timestamptz",
                next.to_rfc3339()
            )
        })
        .collect();
    let next = format!(r#"CASE "_id"{each} ELSE "{NEXT_SEND}" END"#);
    update_by.row_write_sql.insert(NEXT_SEND.to_owned(), next);
}
