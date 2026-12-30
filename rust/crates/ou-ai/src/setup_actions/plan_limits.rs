//! What the project's plan says to what a plan of setup actions makes, asked before its card
//! (Node's `readMonitorPlanRefusal` in `Toolbox/SetupPlan` and
//! `StatusPageService.getCreateRefusal`, #7250, #9995): a project that may not add them is told
//! now, not after someone approved them. The answers are the ones a create of them gives on
//! OneUptime Cloud: pay as you go, which a monitor that runs checks needs on every plan; room
//! under the plan's active monitor limit for every monitor of the plan; and the Free plan's
//! status pages. None on an install without billing.

use std::collections::HashSet;
use std::sync::Arc;

use ou_billing::{
    active_monitor_limit_refusal_message, ActiveMonitorLimitKind, ActiveMonitorPlanLimit,
    ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN,
};
use ou_db_pg::PlanType;
use ou_telemetry::ingestion_keys::{
    IngestionKeyError, PayAsYouGo, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use serde_json::{Map, Value};

use super::monitor::SET_UP_MONITOR;
use super::monitor_records::{
    is_monitor_checking_address, parse_website_address, MonitorCheckingFacts, WebsiteAddress,
};
use super::reads::row_flag;
use super::service_monitor::SET_UP_SERVICE_MONITOR;
use super::status_page::PUBLISH_STATUS_PAGE;
use super::website::{read_website_monitors, SET_UP_WEBSITE_MONITORING};
use super::{arg_string, PlannedCall, SetupActionContext};

/// What a create of a project's status page says on the Free plan once it has its pages
/// (`FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE`).
pub use ou_model_hooks::resource_defaults::{
    FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE, UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE,
};

/// What the plan holds a setup to, as the server is set up (`IsBillingEnabled`'s limits).
#[derive(Clone)]
pub struct PlanLimits {
    /// Whether a project may run what is billed as it is used (`PayAsYouGoBillingService`);
    /// none on an install without billing.
    pub pay_as_you_go: Option<Arc<dyn PayAsYouGo>>,
    /// The active monitors a project on the Free plan may have
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`).
    pub free_plan_active_monitors: usize,
    /// The status pages a project on the Free plan may have
    /// (`ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN`).
    pub free_plan_status_pages: u64,
}

impl Default for PlanLimits {
    /// Node's defaults, with nothing to ask pay as you go.
    fn default() -> Self {
        Self {
            pay_as_you_go: None,
            free_plan_active_monitors: ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN,
            free_plan_status_pages: 1,
        }
    }
}

impl std::fmt::Debug for PlanLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanLimits")
            .field("asks_pay_as_you_go", &self.pay_as_you_go.is_some())
            .field("free_plan_active_monitors", &self.free_plan_active_monitors)
            .field("free_plan_status_pages", &self.free_plan_status_pages)
            .finish()
    }
}

/// What the model is told when the plan has no room for a plan's monitors.
pub fn monitor_plan_refused(refusal: &str) -> String {
    format!(
        "Nothing proposed: the project's plan does not allow it now. {refusal} Tell the person what is needed, in these words."
    )
}

/// What the model is told when the plan has no room for another status page.
pub fn status_page_plan_refused(refusal: &str) -> String {
    format!(
        "Nothing proposed: the project's plan does not allow another status page now. {refusal} Tell the person what is needed, in these words. A status page the project has already can show the monitor: add_monitors_to_status_page adds it."
    )
}

/// A value as a template literal writes it (`${value}`): text as it is, a number as
/// JavaScript writes one, a list's items joined by commas.
fn template_text(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map(super::monitor_records::js_number_text)
            .unwrap_or_else(|| number.to_string()),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => template_text(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// How many monitors the same plan sets up (`countMonitorsSetUpInPlan`): one for each address
/// its website monitoring calls name - once, however many calls name it, and none for an
/// address `is_checked` says a monitor checks already - one for each monitor its monitor calls
/// describe, one for each of a service's recommended monitors it names, and at least the one
/// being checked.
pub fn count_monitors_set_up_in_plan(
    planned: &[PlannedCall],
    is_checked: impl Fn(&WebsiteAddress) -> bool,
) -> usize {
    let mut monitors: HashSet<String> = HashSet::new();
    for call in planned {
        let args = &call.arguments;
        if call.name == SET_UP_WEBSITE_MONITORING {
            let address = parse_website_address(arg_string(args, "address").unwrap_or_default());
            if let Some(address) = address.filter(|address| !is_checked(address)) {
                monitors.insert(format!("website {}", address.url));
            }
        }
        if call.name == SET_UP_MONITOR {
            let kind = arg_string(args, "kind").unwrap_or_default().to_lowercase();
            let key_part = ["address", "metricName", "logContains", "name"]
                .iter()
                .find_map(|key| arg_string(args, key))
                .unwrap_or_default();
            let port = args
                .get("port")
                .map(|port| format!(":{}", template_text(port)))
                .unwrap_or_default();
            if !kind.is_empty() {
                monitors.insert(format!("monitor {kind} {}{port}", key_part.to_lowercase()));
            }
        }
        if call.name == SET_UP_SERVICE_MONITOR {
            let service = arg_string(args, "service").unwrap_or_default();
            let monitor = arg_string(args, "monitor").unwrap_or_default();
            if !service.is_empty() && !monitor.is_empty() {
                monitors.insert(format!("service {} {monitor}", service.to_lowercase()));
            }
        }
    }
    monitors.len().max(1)
}

/// Whether the plan sets up a website monitor (`hasWebsiteMonitoringCall`).
fn has_website_monitoring_call(planned: &[PlannedCall]) -> bool {
    planned
        .iter()
        .any(|call| call.name == SET_UP_WEBSITE_MONITORING)
}

/// How many status pages the same plan publishes, and at least the one being checked
/// (`countStatusPagesSetUpInPlan`).
pub fn count_status_pages_set_up_in_plan(planned: &[PlannedCall]) -> u64 {
    let count = planned
        .iter()
        .filter(|call| call.name == PUBLISH_STATUS_PAGE)
        .count();
    u64::try_from(count.max(1)).unwrap_or(u64::MAX)
}

/// The project's own limit and the Free plan's, the lower of them, its own on a tie
/// (`ActiveMonitorLimit.getLimitOfPlan`): none on a plan with neither.
fn limit_of_plan(
    project_limit: Option<i64>,
    is_free_plan: bool,
    free_plan_limit: usize,
) -> Option<ActiveMonitorPlanLimit> {
    let project = project_limit
        .filter(|limit| *limit >= 1)
        .and_then(|limit| usize::try_from(limit).ok())
        .map(|limit| ActiveMonitorPlanLimit {
            limit,
            kind: ActiveMonitorLimitKind::Plan,
        });
    let free = is_free_plan.then_some(ActiveMonitorPlanLimit {
        limit: free_plan_limit,
        kind: ActiveMonitorLimitKind::FreePlan,
    });
    match (project, free) {
        (Some(project), Some(free)) if free.limit < project.limit => Some(free),
        (Some(project), _) => Some(project),
        (None, free) => free,
    }
}

/// Why the plan has no room for `adding` more active monitors (`ActiveMonitorLimit.getRefusal`):
/// none on an install without billing, on a plan with no limit, or with room. An answer for
/// now: running it asks again.
async fn active_monitor_refusal(
    ctx: &SetupActionContext,
    adding: usize,
) -> Result<Option<String>, sqlx::Error> {
    if !ctx.billing_enabled || adding == 0 {
        return Ok(None);
    }
    let project_limit: Option<i32> =
        sqlx::query_scalar(r#"SELECT "activeMonitorsLimit" FROM "Project" WHERE "_id" = $1"#)
            .bind(ctx.project_id)
            .fetch_optional(&ctx.pool)
            .await?
            .flatten();
    let Some(limit) = limit_of_plan(
        project_limit.map(i64::from),
        ctx.props.current_plan == Some(PlanType::Free),
        ctx.plan_limits.free_plan_active_monitors,
    ) else {
        return Ok(None);
    };
    // Every monitor but a Manual one, on, off or archived (`COUNT_STATEMENT`).
    let active_monitors: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Monitor"
            WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_one(&ctx.pool)
    .await?;
    Ok(active_monitor_limit_refusal_message(
        limit,
        usize::try_from(active_monitors).unwrap_or(0),
        adding,
    ))
}

/// Why the plan does not let the monitors of the answer's plan be set up now
/// (`readMonitorPlanRefusal`): pay as you go first, then room for them all - counted again
/// without the addresses a monitor checks already, which get no second monitor. Unreadable,
/// it is an error: the card shows, and running it says what went wrong.
pub async fn read_monitor_plan_refusal(ctx: &SetupActionContext) -> Result<Option<String>, String> {
    if !ctx.billing_enabled {
        return Ok(None);
    }
    if let Some(pay_as_you_go) = &ctx.plan_limits.pay_as_you_go {
        match pay_as_you_go.require(&ctx.project_id.to_string()).await {
            Ok(()) => {}
            Err(IngestionKeyError::PaymentRequired(_)) => {
                return Ok(Some(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string()))
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    let refusal =
        active_monitor_refusal(ctx, count_monitors_set_up_in_plan(&ctx.planned, |_| false))
            .await
            .map_err(|error| error.to_string())?;
    if refusal.is_none() || !has_website_monitoring_call(&ctx.planned) {
        return Ok(refusal);
    }
    // No room for them all: counted again without the addresses a monitor checks already, read
    // as the person, as the website monitoring call reads them.
    let website_monitors = read_website_monitors(ctx)
        .await
        .map_err(|error| error.to_string())?;
    let facts: Vec<MonitorCheckingFacts> = website_monitors
        .iter()
        .map(|monitor: &Map<String, Value>| MonitorCheckingFacts {
            monitor_steps: monitor.get("monitorSteps").cloned(),
            is_archived: row_flag(monitor, "isArchived"),
            disable_active_monitoring: row_flag(monitor, "disableActiveMonitoring"),
        })
        .collect();
    active_monitor_refusal(
        ctx,
        count_monitors_set_up_in_plan(&ctx.planned, |address| {
            facts
                .iter()
                .any(|monitor| is_monitor_checking_address(monitor, address))
        }),
    )
    .await
    .map_err(|error| error.to_string())
}

/// Why the plan does not let the answer's status pages be published now
/// (`StatusPageService.getCreateRefusal`): an unpaid subscription adds none, and on the Free
/// plan a project has its few. None on an install without billing.
pub async fn read_status_page_plan_refusal(
    ctx: &SetupActionContext,
) -> Result<Option<String>, sqlx::Error> {
    if !ctx.billing_enabled {
        return Ok(None);
    }
    if ctx.props.is_subscription_unpaid {
        return Ok(Some(UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE.to_string()));
    }
    if ctx.props.current_plan != Some(PlanType::Free) {
        return Ok(None);
    }
    let status_pages: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_one(&ctx.pool)
    .await?;
    let adding = count_status_pages_set_up_in_plan(&ctx.planned);
    let after = u64::try_from(status_pages)
        .unwrap_or(0)
        .saturating_add(adding);
    Ok((after > ctx.plan_limits.free_plan_status_pages)
        .then(|| FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, arguments: Value) -> PlannedCall {
        PlannedCall {
            name: name.to_string(),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn a_plans_monitors_are_counted_once_each() {
        let planned = vec![
            call(
                SET_UP_WEBSITE_MONITORING,
                json!({ "address": "example.com" }),
            ),
            call(
                SET_UP_WEBSITE_MONITORING,
                json!({ "address": "https://example.com" }),
            ),
            call(
                SET_UP_WEBSITE_MONITORING,
                json!({ "address": "api.example.com" }),
            ),
            call(
                SET_UP_MONITOR,
                json!({ "kind": "Port", "address": "DB.internal", "port": 5432 }),
            ),
            call(
                SET_UP_MONITOR,
                json!({ "kind": "port", "address": "db.internal", "port": 5432 }),
            ),
            call(
                SET_UP_MONITOR,
                json!({ "kind": "metric", "metricName": "cpu" }),
            ),
            call(SET_UP_MONITOR, json!({ "address": "no.kind" })),
            call(
                SET_UP_SERVICE_MONITOR,
                json!({ "service": "Checkout", "monitor": "errors" }),
            ),
            call(
                SET_UP_SERVICE_MONITOR,
                json!({ "service": "checkout", "monitor": "errors" }),
            ),
            call(SET_UP_SERVICE_MONITOR, json!({ "service": "checkout" })),
            call(PUBLISH_STATUS_PAGE, json!({ "monitors": ["x"] })),
        ];
        assert_eq!(count_monitors_set_up_in_plan(&planned, |_| false), 5);
        // An address a monitor checks already gets no second monitor.
        assert_eq!(
            count_monitors_set_up_in_plan(&planned, |address| address.host == "example.com"),
            4
        );
        // At least the one being checked.
        assert_eq!(count_monitors_set_up_in_plan(&[], |_| false), 1);
        assert_eq!(count_status_pages_set_up_in_plan(&planned), 1);
        assert_eq!(
            count_status_pages_set_up_in_plan(&[
                call(PUBLISH_STATUS_PAGE, json!({})),
                call(PUBLISH_STATUS_PAGE, json!({}))
            ]),
            2
        );
    }

    #[test]
    fn the_lower_limit_holds_its_own_on_a_tie() {
        let limit =
            |project, free| limit_of_plan(project, free, 10).map(|limit| (limit.limit, limit.kind));
        assert_eq!(limit(None, false), None);
        assert_eq!(limit(Some(0), false), None);
        assert_eq!(
            limit(None, true),
            Some((10, ActiveMonitorLimitKind::FreePlan))
        );
        assert_eq!(
            limit(Some(10), true),
            Some((10, ActiveMonitorLimitKind::Plan))
        );
        assert_eq!(
            limit(Some(25), true),
            Some((10, ActiveMonitorLimitKind::FreePlan))
        );
        assert_eq!(
            limit(Some(5), false),
            Some((5, ActiveMonitorLimitKind::Plan))
        );
    }

    #[test]
    fn a_port_is_written_as_a_template_writes_it() {
        assert_eq!(template_text(&json!(5432)), "5432");
        assert_eq!(template_text(&json!("443")), "443");
        assert_eq!(template_text(&json!(null)), "null");
        assert_eq!(template_text(&json!([1, null, "a"])), "1,,a");
        assert_eq!(template_text(&json!({})), "[object Object]");
    }
}
