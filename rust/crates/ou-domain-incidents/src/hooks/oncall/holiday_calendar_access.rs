//! Who may change a holiday calendar, or a holiday in one. Every team's schedules, on-call rules
//! and service hours can follow it, and it has neither owners nor labels for a narrower permission
//! to be held to: changing one takes a permission over the whole project, as a global user
//! override does. The Dashboard locks its buttons with the same words (`HolidayCalendarLock.ts`).

use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::{holds_project_wide, DatabaseRequestType, DbError, InteractionProps};
use ou_schema_ir::PgTableDescriptor;

/// What refuses a caller whose permission reaches only some of the project's schedules.
pub const HOLIDAY_CALENDAR_CHANGE_REFUSAL: &str = "Holiday calendars are shared by the whole project, and your permission covers only some of its on-call schedules. Someone whose permission covers every on-call schedule can add or change holiday calendars.";

/// Refuses `change` of `table`, the holiday calendars or their holidays, to somebody whose
/// permission for it is limited to labels or to what they own, or blocked for some labels. Whoever
/// holds no permission for it at all is refused before this is asked.
pub(crate) fn check_holiday_calendar_access(
    table: &PgTableDescriptor,
    change: DatabaseRequestType,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
    if holds_project_wide(&held.rows, RbacEngine::table_permissions(table, change)) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        HOLIDAY_CALENDAR_CHANGE_REFUSAL.to_string(),
    ))
}
