//! `set_up_service_monitor` (Node's `SetUpServiceMonitorTool`, #7243): one of the monitors the
//! telemetry guided setup recommends for a service - failing requests, slow ones, unhandled
//! exceptions or a spike in error logs - each the monitor the service's Recommendations tab
//! makes, opening an alert for the team, shown on a card in every mode and made as the person
//! once they approve it.
//!
//! What cannot be made is said before the card: a service that does not exist or sends nothing
//! yet, a monitor of data the project does not send (it would never fire), one the service has
//! already (the recommendation's fingerprint), and a project missing its statuses or severities.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use ou_model_hooks::monitor_fingerprint::{monitor_steps, step_fingerprint};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart, MONITOR_KIND, MONITOR_SET_UP, OPENS_ALERTS_FOR_TEAM};
use super::plan_limits::{monitor_plan_refused, read_monitor_plan_refusal};
use super::reads::{
    create_with_free_name, describe_monitor_price, read_as_person, row_flag, row_id,
    LIMIT_PER_PROJECT,
};
use super::service_recommendations::{
    build_service_monitor, monitor_name, recommendation_fingerprints, service_recommendation,
    telemetry_recommendations, ServiceMonitorDefaults, ServiceRecommendation,
    TELEMETRY_RECOMMENDATION_MILESTONES, TELEMETRY_RECOMMENDED_TEMPLATES,
};
use super::words::{json_text, text, CardWords, Sentence};
use super::{
    arg_string, create_permissions, ActionFailure, ActionResult, Prepared, SetupAction,
    SetupActionContext, SetupRefusal, ToolRefusal,
};

/// The tool's name (`SET_UP_SERVICE_MONITOR_TOOL_NAME`).
pub const SET_UP_SERVICE_MONITOR: &str = "set_up_service_monitor";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.serviceMonitor`).
const PLAN_ORDER: u32 = 25;

/// The monitors a call names, as the person says them, by the Service catalog template each is
/// (`SERVICE_MONITOR_TEMPLATES`).
pub const SERVICE_MONITOR_TEMPLATES: [(&str, &str); 4] = [
    ("errors", "service-error-burst"),
    ("slow_requests", "service-latency-p95"),
    ("exceptions", "service-unhandled-exceptions"),
    ("error_logs", "service-error-log-spike"),
];

/// The kinds of data a monitor reads, by the first-data mark of each (`DATA_KIND_BY_MILESTONE`).
const DATA_KIND_BY_MILESTONE: [(&str, &str); 4] = [
    ("first_traces_received", "traces"),
    ("first_metrics_received", "metrics"),
    ("first_exceptions_received", "exceptions"),
    ("first_logs_received", "logs"),
];

/// What the model is told it does.
const DESCRIPTION: &str = "Create one of the monitors the telemetry guided setup recommends for a service that sends telemetry: errors (failing requests), slow_requests (p95 latency), exceptions (unhandled exceptions) or error_logs (a spike in error logs). Each opens an alert for the team, never an incident on a status page, and is the monitor the service's Recommendations tab makes. For 'monitor my checkout service' or 'alert me when the checkout service fails', call it once for each of the four, in the same answer, so each is a line of the card the person can skip: a monitor of data the project does not send, or one the service has already, is refused before the card. It always shows the person an approval card, in every mode.";

/// The card's title (`AI_ACTION_TITLES.setUpServiceMonitor`).
const TITLE: &str = "Create monitor {{monitor}}";
/// The card's title before the call names one (`AI_ACTION_TITLES.setUpServiceMonitorUnnamed`).
const TITLE_UNNAMED: &str = "Create a recommended monitor for a service";
/// `AI_ACTION_LINES.serviceMonitorOpensAlerts`.
const SERVICE_MONITOR_OPENS_ALERTS: &str = "It reads the data {{service}} sends and opens an alert for your team: alerts never appear on a status page.";
/// The chip under the answer (`AI_TOOL_CITATIONS.setUpMonitor`).
const SET_UP_MONITOR_CITATION: &str = "Set up monitor \"{{name}}\"";

/// The template a call names (`readServiceMonitorTemplate`).
fn read_template(args: &Map<String, Value>) -> Option<&'static str> {
    let word = arg_string(args, "monitor")?.to_lowercase();
    SERVICE_MONITOR_TEMPLATES
        .iter()
        .find(|(each, _)| *each == word)
        .map(|(_, template)| *template)
}

/// What the model is told when the call names no monitor of the four (`NAME_THE_MONITOR`).
fn name_the_monitor() -> String {
    let words: Vec<&str> = SERVICE_MONITOR_TEMPLATES
        .iter()
        .map(|(word, _)| *word)
        .collect();
    format!(
        "Nothing proposed: name the recommended monitor - {} - one call for each, in the same answer, so each is a line the person can skip.",
        words.join(", ")
    )
}

/// A service of the project that may be monitored: its id, its name, and whether it sent data.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundService {
    id: Uuid,
    name: String,
    has_sent_data: bool,
}

/// The service a call names, by its name without case, as the person reads it (`findService`).
async fn find_service(
    ctx: &SetupActionContext,
    name: &str,
) -> Result<Option<FoundService>, DbError> {
    let wanted = name.trim().to_lowercase();
    let mut query = Map::new();
    query.insert(
        "name".to_string(),
        json!({ "_type": "Search", "value": name.trim() }),
    );
    let rows = read_as_person(
        ctx,
        "Service",
        query,
        &["_id", "name", "lastSeenAt"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await?;
    Ok(rows.into_iter().find_map(|row| {
        let found = row.get("name").and_then(Value::as_str)?;
        if found.to_lowercase() != wanted {
            return None;
        }
        Some(FoundService {
            id: row_id(&row, "_id")?,
            name: if found.is_empty() {
                name.to_string()
            } else {
                found.to_string()
            },
            has_sent_data: row.get("lastSeenAt").is_some_and(|seen| !seen.is_null()),
        })
    }))
}

/// The project's first data that has arrived, as the guided setup reads it
/// (`readFirstDataReached`); none when it cannot be read - not known, so the setup's three are
/// offered.
async fn read_first_data_reached(ctx: &SetupActionContext) -> Option<Vec<String>> {
    let mut query = Map::new();
    query.insert(
        "milestone".to_string(),
        json!({ "_type": "Includes", "value": TELEMETRY_RECOMMENDATION_MILESTONES }),
    );
    let rows = read_as_person(
        ctx,
        "ProjectMilestone",
        query,
        &["_id", "milestone"],
        None,
        u32::try_from(TELEMETRY_RECOMMENDATION_MILESTONES.len()).unwrap_or(u32::MAX),
    )
    .await
    .ok()?;
    Some(
        rows.iter()
            .filter_map(|row| row.get("milestone").and_then(Value::as_str))
            .filter(|milestone| TELEMETRY_RECOMMENDATION_MILESTONES.contains(milestone))
            .map(str::to_string)
            .collect(),
    )
}

/// What a project lacks to build a recommended monitor, as the model is told it
/// (`MISSING_DEFAULT_SENTENCES`).
const OPERATIONAL_STATUS_MISSING: &str = "This project has no operational monitor status. Add one under Monitors > Settings > Monitor Status.";
const OFFLINE_STATUS_MISSING: &str = "This project has no offline monitor status. Add one under Monitors > Settings > Monitor Status.";
const INCIDENT_SEVERITY_MISSING: &str = "This project has no incident severity. Add one under Incidents > Settings > States & Severities > Incident Severity.";
const ALERT_SEVERITY_MISSING: &str =
    "This project has no alert severity. Add one under Alerts > Settings > States & Severities > Alert Severity.";

/// The statuses and severities a recommended monitor is built on, read as the person and picked
/// as a Recommendations tab picks them (`readServiceMonitorDefaults`, `pickServiceMonitorDefaults`):
/// live ones, in their order; what is missing when the project lacks one.
async fn read_service_monitor_defaults(
    ctx: &SetupActionContext,
) -> Result<Result<ServiceMonitorDefaults, &'static str>, DbError> {
    let live = || {
        let mut query = Map::new();
        query.insert("isArchived".to_string(), json!(false));
        query
    };
    let (statuses, incident_severities, alert_severities) = tokio::try_join!(
        read_as_person(
            ctx,
            "MonitorStatus",
            live(),
            &["_id", "isOperationalState", "isOfflineState"],
            Some(("priority", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "IncidentSeverity",
            live(),
            &["_id"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "AlertSeverity",
            live(),
            &["_id"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
    )?;
    let status = |flag: &str| {
        statuses
            .iter()
            .find(|status| row_flag(status, flag))
            .and_then(|status| row_id(status, "_id"))
    };
    let Some(online) = status("isOperationalState") else {
        return Ok(Err(OPERATIONAL_STATUS_MISSING));
    };
    let Some(offline) = status("isOfflineState") else {
        return Ok(Err(OFFLINE_STATUS_MISSING));
    };
    let Some(incident) = incident_severities
        .first()
        .and_then(|row| row_id(row, "_id"))
    else {
        return Ok(Err(INCIDENT_SEVERITY_MISSING));
    };
    let Some(alert) = alert_severities.first().and_then(|row| row_id(row, "_id")) else {
        return Ok(Err(ALERT_SEVERITY_MISSING));
    };
    Ok(Ok(ServiceMonitorDefaults {
        online_monitor_status_id: online,
        offline_monitor_status_id: offline,
        incident_severity_id: incident,
        alert_severity_id: alert,
    }))
}

/// The project's monitor that covers the recommendation for the service already - made by the
/// guided setup, a Recommendations tab or this - by the tab's own test, the recommendation's
/// fingerprint, as the person reads the project's monitors of its type (`findCoveringMonitor`).
async fn find_covering_monitor(
    ctx: &SetupActionContext,
    recommendation: &ServiceRecommendation,
    service: &FoundService,
    defaults: &ServiceMonitorDefaults,
) -> Result<Option<(Uuid, String)>, DbError> {
    let fingerprints =
        recommendation_fingerprints(recommendation, service.id, &service.name, defaults);
    if fingerprints.is_empty() {
        return Ok(None);
    }
    let mut query = Map::new();
    query.insert(
        "monitorType".to_string(),
        json!(recommendation.monitor_type),
    );
    let monitors = read_as_person(
        ctx,
        "Monitor",
        query,
        &["_id", "name", "monitorSteps"],
        Some(("name", "ASC")),
        LIMIT_PER_PROJECT,
    )
    .await?;
    // The first monitor of each fingerprint stands, as the tab reads them.
    for fingerprint in &fingerprints {
        for monitor in &monitors {
            let Some(id) = row_id(monitor, "_id") else {
                continue;
            };
            let covers = monitor_steps(monitor.get("monitorSteps"))
                .iter()
                .filter_map(step_fingerprint)
                .any(|each| each == *fingerprint);
            if covers {
                let name = monitor
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                return Ok(Some((id, name)));
            }
        }
    }
    Ok(None)
}

/// What a call would make (`ServiceMonitorPlan`).
#[derive(Debug, Clone)]
struct ServiceMonitorPlan {
    service: FoundService,
    recommendation: &'static ServiceRecommendation,
    monitor_name: String,
    defaults: ServiceMonitorDefaults,
}

/// What a call would make, or why it cannot be made (`readServiceMonitor`).
async fn read_service_monitor(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<Result<ServiceMonitorPlan, SetupRefusal>, DbError> {
    let refused = |told: String| Ok(Err(SetupRefusal::told(told)));
    let Some(template_id) = read_template(args) else {
        return refused(name_the_monitor());
    };
    let named = arg_string(args, "service").unwrap_or_default();
    let service = if named.is_empty() {
        None
    } else {
        find_service(ctx, named).await?
    };
    let Some(service) = service else {
        let what = if named.is_empty() {
            "no service was named".to_string()
        } else {
            format!("\"{named}\" is no service of this project that sends telemetry")
        };
        return refused(format!("Nothing proposed: {what}. query_telemetry_resources lists the project's services by name: name one of them, or tell the person to send its logs, metrics and traces first, with the telemetry guided setup."));
    };
    if !service.has_sent_data {
        return refused(format!(
            "Nothing proposed: the service \"{}\" has not sent any data yet, so a monitor of it would never fire. Tell the person to send its logs, metrics and traces first, with the telemetry guided setup, and to ask again once data arrives.",
            service.name
        ));
    }
    let reached = read_first_data_reached(ctx).await;
    let offered = telemetry_recommendations(reached.as_deref());
    let Some(recommendation) = offered
        .iter()
        .copied()
        .find(|each| each.template_id == template_id)
    else {
        let reads: Vec<&str> = TELEMETRY_RECOMMENDED_TEMPLATES
            .iter()
            .find(|(template, _)| *template == template_id)
            .map(|(_, feeds)| feeds.to_vec())
            .unwrap_or_default()
            .into_iter()
            .map(|milestone| {
                DATA_KIND_BY_MILESTONE
                    .iter()
                    .find(|(each, _)| *each == milestone)
                    .map_or(milestone, |(_, kind)| *kind)
            })
            .collect();
        let recommended: Vec<String> = offered
            .iter()
            .map(|each| {
                SERVICE_MONITOR_TEMPLATES
                    .iter()
                    .find(|(_, template)| *template == each.template_id)
                    .map_or_else(|| each.template_id.clone(), |(word, _)| (*word).to_string())
            })
            .collect();
        let name = service_recommendation(template_id)
            .map_or(template_id.to_string(), |recommendation| {
                recommendation.name.clone()
            });
        return refused(format!(
            "Nothing proposed: the \"{name}\" monitor reads {}, which this project has not sent yet, so it would never fire. The monitors its data feeds now: {}. Say so in one sentence.",
            reads.join(" or "),
            recommended.join(", ")
        ));
    };
    let defaults = match read_service_monitor_defaults(ctx).await? {
        Ok(defaults) => defaults,
        Err(missing) => return refused(missing.to_string()),
    };
    let monitor_name = monitor_name(recommendation, &service.name);
    if let Some((_, covering)) =
        find_covering_monitor(ctx, recommendation, &service, &defaults).await?
    {
        let named = if covering.is_empty() {
            monitor_name.clone()
        } else {
            covering
        };
        return refused(format!(
            "Nothing proposed: the monitor \"{named}\" already watches \"{}\" this way, so no second one is made. Say so in one sentence, naming it.",
            service.name
        ));
    }
    Ok(Ok(ServiceMonitorPlan {
        service,
        recommendation,
        monitor_name,
        defaults,
    }))
}

/// `set_up_service_monitor`.
#[derive(Debug, Clone, Copy)]
pub struct SetUpServiceMonitor;

#[async_trait]
impl SetupAction for SetUpServiceMonitor {
    fn name(&self) -> &'static str {
        SET_UP_SERVICE_MONITOR
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        let words: Vec<&str> = SERVICE_MONITOR_TEMPLATES
            .iter()
            .map(|(word, _)| *word)
            .collect();
        json!({
            "type": "object",
            "properties": {
                "service": {
                    "type": "string",
                    "description": "The service, by its name (query_telemetry_resources lists them)."
                },
                "monitor": {
                    "type": "string",
                    "enum": words,
                    "description": "Which recommended monitor: errors, slow_requests, exceptions or error_logs."
                }
            },
            "required": ["service", "monitor"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("Monitor")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Monitors, ProductKey::Services]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        let recommendation = read_template(args).and_then(service_recommendation);
        match (recommendation, arg_string(args, "service")) {
            (Some(recommendation), Some(service)) => Sentence::of(
                TITLE,
                vec![("monitor", json_text(&monitor_name(recommendation, service)))],
            ),
            _ => Sentence::plain(TITLE_UNNAMED),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(Ok(plan)) = read_service_monitor(&args, ctx).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let mut arguments = args;
        arguments.insert("service".to_string(), json!(plan.service.name));
        arguments.insert("serviceId".to_string(), json!(plan.service.id.to_string()));
        let mut description = vec![Sentence::of(
            SERVICE_MONITOR_OPENS_ALERTS,
            vec![("service", text(&plan.service.name))],
        )];
        description.extend(describe_monitor_price(ctx));
        Prepared {
            arguments,
            words: CardWords {
                title: Some(Sentence::of(
                    TITLE,
                    vec![("monitor", json_text(&plan.monitor_name))],
                )),
                description,
                named_arguments: vec!["monitor".to_string()],
                described_arguments: vec!["service".to_string(), "serviceId".to_string()],
                ..CardWords::default()
            },
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        // Unreadable now: running it says why.
        if let Ok(Err(refusal)) = read_service_monitor(args, ctx).await {
            return Some(refusal);
        }
        // The plan's room, for the whole plan.
        match read_monitor_plan_refusal(ctx).await {
            Ok(Some(refusal)) => Some(SetupRefusal {
                told_model: monitor_plan_refused(&refusal),
                refusal: Some(ToolRefusal::Plan),
            }),
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        // Read again now: the service's monitor may have been made since the card was shown.
        let plan = read_service_monitor(args, ctx)
            .await?
            .map_err(|refusal| ActionFailure::BadData(refusal.told_model))?;
        let mut monitor = build_service_monitor(
            plan.recommendation,
            plan.service.id,
            &plan.service.name,
            &plan.defaults,
        );
        monitor.insert("name".to_string(), json!(plan.monitor_name));
        // Its name is the recommendation's: numbered, not refused, if it is taken.
        let created = create_with_free_name(ctx, "Monitor", monitor, Map::new()).await?;
        let monitor_id = row_id(&created, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new monitor has no id".to_string()))?;
        let monitor_name = created
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&plan.monitor_name)
            .to_string();
        Ok(ActionResult {
            text_for_llm: format!(
                "Created the monitor \"{monitor_name}\" for the service \"{}\": the \"{}\" monitor its Recommendations tab recommends ({}). It opens an alert for the team, never an incident on a status page; who is told is the project's on-call rules for alerts, which who_is_told answers. To show customers instead, the person switches the monitor to open an incident.",
                plan.service.name,
                plan.recommendation.name,
                crate::prompt_text::field(
                    Some(&plan.recommendation.description),
                    crate::prompt_text::MAX_PROMPT_FIELD_LENGTH,
                    None,
                ),
            ),
            row_count: 1,
            citation: Sentence::of(
                SET_UP_MONITOR_CITATION,
                vec![("name", text(&monitor_name))],
            ),
            citation_target: Some(json!({
                "type": "MonitorView",
                "params": { "monitorId": monitor_id.to_string() }
            })),
            // Its card: it opens alerts for the team (`WidgetBuilder.actionCard`).
            card: Some(ActionCard {
                title: MONITOR_SET_UP,
                heading: monitor_name.clone(),
                kind: MONITOR_KIND,
                line: vec![LinePart::Sentence(Sentence::plain(OPENS_ALERTS_FOR_TEAM))],
                facts: None,
                link: Some(json!({
                    "type": "MonitorView",
                    "params": { "monitorId": monitor_id.to_string() }
                })),
                test_page: None,
            }),
            record_seen: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_actions::SetupAction;

    #[test]
    fn service_monitor_action_metadata_and_title_branches_are_covered() {
        let action = SetUpServiceMonitor;
        assert_eq!(action.plan_order(), PLAN_ORDER);
        assert!(!action.products().is_empty());
        assert!(!action.required_permission_groups(&Map::new()).is_empty());

        let unnamed = action.title(&Map::new());
        assert_eq!(unnamed.template, TITLE_UNNAMED);

        let mut args = Map::new();
        args.insert("service".to_string(), json!("checkout"));
        args.insert("monitor".to_string(), json!("errors"));
        let named = action.title(&args);
        assert_eq!(named.template, TITLE);
    }
}
