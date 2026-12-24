//! The hooks of a workspace summary (Node's `WorkspaceNotificationSummaryService`): one that could
//! never be sent is refused as it is written, and when it goes out next is worked out from its
//! schedule as it is made, as the schedule is changed and as it is switched on again.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::report_schedule::{self, ScheduleColumns};
use ou_model_hooks::workspace_condition_ids::{check_records_named, names_records};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::workspace_summary_setup::{normalize_write, DEFAULT_LOOKBACK_DAYS};

const NEXT_SEND: &str = "nextSendAt";

/// The columns of a stored summary that say when a change of it lets it go out, and whom its
/// conditions name already.
const STORED: [&str; 8] = [
    "_id",
    "projectId",
    "filters",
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
        if !create_by.props.is_root {
            let project = create_by.data.get("projectId").and_then(relation_id::read);
            let project = project.or_else(|| create_by.props.normalized_tenant_id());
            let filters = create_by.data.get_mut("filters");
            if let (Some(project), Some(filters)) = (project, filters) {
                check_records_named(ctx.service, &project, filters, None).await?;
            }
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
        let names_records =
            !update_by.props.is_root && names_records(update_by.data.get("filters"));
        if !moves_next_send && !names_records {
            return Ok(OnUpdate::new(update_by));
        }

        let select = STORED.map(|column| (column.to_owned(), json!(true)));
        let summaries = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &Map::from_iter(select))
            .await?;
        if let Some(filters) = update_by.data.get_mut("filters").filter(|_| names_records) {
            for summary in &summaries {
                if let Some(project) = summary.get("projectId").and_then(relation_id::read) {
                    check_records_named(ctx.service, &project, filters, summary.get("filters"))
                        .await?;
                }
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
