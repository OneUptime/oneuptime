//! MonitorAPI, MonitorTemplateAPI, and MonitorTemplateChangeAPI handlers split into
//! `monitor_routes`, `template_sync`, `template_differences`, and `template_changes`.

mod monitor_routes;
mod template_changes;
mod template_differences;
mod template_sync;

pub(super) use monitor_routes::{
    active_monitor_limit, assert_member_may_read, cloud_resource_suggestions,
    convert_query_with_ai, host_service_monitors, kubernetes_warning_events_monitors,
    list_telemetry, monitor_uptime_summary, recommendation_coverage, refresh_monitor_status,
    series_open_records,
};
pub(super) use template_changes::{
    template_change_active_for_project, template_change_active_for_template,
    template_change_auto_import_monitors, template_change_get, template_change_retry,
    template_change_start, template_change_stop,
};
pub(super) use template_differences::{
    template_differences_of_linked, template_differences_of_one,
};
pub(super) use template_sync::{
    template_link_monitor, template_sync_linked, template_sync_one, template_unlink_monitor,
};
