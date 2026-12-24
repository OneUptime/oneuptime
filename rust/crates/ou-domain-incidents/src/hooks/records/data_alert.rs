//! What an alert of Data Observability is about, written down once the alert exists.

use super::*;
use ou_db_pg::heap_future::boxed;
use ou_model_hooks::data_alert_cause::{self, HandedOverDataAlert};

/// Node's `MonitorCreateAdditionsUtil`, for an alert of a data monitor: what the alert is about
/// and what caused it (`miscDataProps.monitorCreateAdditions.dataAlert`, from OneUptime's own
/// write only), written down once the alert exists. Never fails the alert: what could not be
/// written is left to its follow-up job.
pub(super) async fn write_down_data_alert(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    alert_id: &str,
    project_id: &str,
    on_create: &OnCreate,
) {
    let create_by = &on_create.create_by;
    let data_alert = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(|additions| additions.get("dataAlert"))
        .and_then(HandedOverDataAlert::from_json);
    let (Some(data_alert), Some(pool)) = (data_alert, postgres.or(ctx.service.primary_pool()))
    else {
        return;
    };
    let (Ok(project_id), Ok(alert_id)) = (Uuid::parse_str(project_id), Uuid::parse_str(alert_id))
    else {
        return;
    };
    let finish =
        boxed(|| data_alert_cause::finish(ctx.service, pool, project_id, alert_id, &data_alert));
    if !finish.await {
        on_create.steps_left.leave();
    }
}
