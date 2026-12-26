//! The forms that declare an incident and plan a maintenance event in Slack, and what becomes
//! of a sent one (Node's `SlackIncidentActions` and `SlackScheduledMaintenanceActions`). What is
//! asked and made, both chats share: [`crate::chat_create`].

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::answer::{SlackPlace, SlackSender};
use super::commands::member_of;
use super::form::{input, modal, option, plain, text_box, text_box_of, Menu, Problems};
use super::form_origin::FormOrigin;
use super::payload_of;
use crate::chat_create::{
    start_of, ChoiceList, Created, Creates, IncidentForm, MaintenanceForm, SubmittedIncident,
    SubmittedMaintenance, MAX_INCIDENT_TITLE_LENGTH, MAX_MAINTENANCE_TITLE_LENGTH, MAX_PICKS,
};
use crate::chat_members::ChatRefusal;
use crate::chat_reader::{ChatReader, Row};
use crate::router::workspace_common::{chat_reader_of, database_of};
use crate::router::{parse_form_params, NotificationRouterState};
use crate::workspace_app_outcomes::slack_request_workspace;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock};

/// The forms' callback ids. Node's forms have the same, with the same fields.
pub(super) const SUBMIT_INCIDENT: &str = "SubmitNewIncident";
pub(super) const SUBMIT_MAINTENANCE: &str = "SubmitNewScheduledMaintenance";

/// The field that searches as somebody types.
const RESOURCES: &str = "affectedResources";

/// The most it is offered at once: as many as Slack takes.
const MAX_OFFERED: usize = 100;

/// The event's times.
const STARTS_AT: &str = "startDate";
const ENDS_AT: &str = "endDate";

/// Opens the form that declares an incident.
pub(super) async fn open_incident(
    reader: &ChatReader<'_>,
    place: &SlackPlace,
    title: &str,
) -> Result<(), ChatRefusal> {
    let channel_id = place.sender.channel_id.as_deref().unwrap_or_default();
    let form = reader.incident_form(title, channel_id).await?;
    let origin = place.sender.origin(reader.member.project_id);
    let view = incident_view(reader.product_name, &form, &origin);
    place.open(&view, Creates::Incident.action()).await
}

/// The form that declares an incident, sent.
pub(super) async fn declare(
    reader: &ChatReader<'_>,
    place: &SlackPlace,
    sent: &SubmittedIncident,
) -> Result<(), ChatRefusal> {
    tell(place, &reader.declare_incident(sent).await?).await;
    Ok(())
}

/// `POST /api/slack/options-load`: what a form's search for affected resources finds, of those
/// the member who types may read. Slack shows any other answer as its own error, so that a
/// failure finds nothing.
pub(crate) async fn handle_slack_options_load(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let found = resources_for(&state, &body).await.unwrap_or_default();
    Json(json!({ "options": found })).into_response()
}

async fn resources_for(state: &NotificationRouterState, body: &Bytes) -> Option<Vec<Value>> {
    let payload = payload_of(&parse_form_params(body), body)?;
    if payload.get("action_id")?.as_str()? != RESOURCES {
        return None;
    }
    let (pool, _) = database_of(state)?;
    let workspace = slack_request_workspace(payload.as_object()?);
    let sender = SlackSender::of_press(&workspace, &payload);
    let member = member_of(state, pool, &sender).await.ok()?;
    let reader = chat_reader_of(state, &member)?;
    let typed = payload.get("value").and_then(Value::as_str);
    let found = reader.search_resources(typed.unwrap_or_default(), MAX_OFFERED);
    let found = found.await;
    Some(
        found
            .iter()
            .map(|resource| option(&resource.title(), &resource.value()))
            .collect(),
    )
}

/// Opens the form that plans a maintenance event.
pub(super) async fn open_maintenance(
    reader: &ChatReader<'_>,
    place: &SlackPlace,
    title: &str,
) -> Result<(), ChatRefusal> {
    let form = reader.maintenance_form(title).await?;
    let origin = place.sender.origin(reader.member.project_id);
    let view = maintenance_view(reader.product_name, &form, &origin);
    place.open(&view, Creates::Maintenance.action()).await
}

/// The form that plans a maintenance event, sent.
pub(super) async fn plan(
    reader: &ChatReader<'_>,
    place: &SlackPlace,
    sent: &SubmittedMaintenance,
) -> Result<(), ChatRefusal> {
    tell(place, &reader.plan_maintenance(sent, None).await?).await;
    Ok(())
}

/// Tells the channel the form was opened in what was made, or else whoever made it. What they
/// picked and did not get is only for them.
async fn tell(place: &SlackPlace, created: &Created) {
    if !place.tell_the_channel(&created.confirmation).await {
        place.answer(&created.confirmation).await;
    }
    if let Some(left_out) = &created.left_out {
        place.answer(left_out).await;
    }
}

/// The event of a sent form, or what is wrong with its times.
pub(super) fn read_maintenance(sent: &Row) -> Result<SubmittedMaintenance, Problems> {
    let (starts_at, ends_at) = times_of(sent, Utc::now())?;
    Ok(SubmittedMaintenance::read(sent, starts_at, ends_at))
}

fn times_of(sent: &Row, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>), Problems> {
    let moment = |field: &str| DateTime::from_timestamp(sent.get(field)?.as_i64()?, 0);
    let start = match moment(STARTS_AT) {
        None => Err("Pick a start."),
        Some(at) => start_of(at, now).ok_or("This is in the past. Pick a start in the future."),
    };
    let end = match moment(ENDS_AT) {
        None => Err("Pick an end."),
        Some(at) if at <= now => Err("This is in the past. Pick an end in the future."),
        Some(at) => Ok(at),
    };
    match (start, end) {
        (Ok(start), Ok(end)) if end > start => Ok((start, end)),
        (Ok(_), Ok(_)) => Err(vec![(ENDS_AT, "Pick an end after the start.".to_owned())]),
        (start, end) => Err([(STARTS_AT, start.err()), (ENDS_AT, end.err())]
            .into_iter()
            .filter_map(|(field, problem)| Some((field, problem?.to_owned())))
            .collect()),
    }
}

/// How many of a list the form leaves out, after what the field says anyway.
fn hint_of(
    hint: Option<&str>,
    list: &ChoiceList,
    what: &str,
    product_name: &str,
) -> Option<String> {
    let shown = list.choices.len();
    let left_out = (list.total > shown).then(|| {
        format!(
            "Showing the first {shown} of {} {what}, by name. You can add others in {product_name} once it is created.",
            list.total
        )
    });
    match (hint, left_out) {
        (Some(hint), Some(left_out)) => Some(format!("{hint} {left_out}")),
        (hint, left_out) => left_out.or_else(|| hint.map(str::to_owned)),
    }
}

/// The monitors, and the status they get, which is asked once there are monitors to pick.
fn monitor_fields(
    name: &str,
    label: &str,
    hint: Option<&str>,
    status_hint: Option<&str>,
    monitors: &ChoiceList,
    statuses: &ChoiceList,
) -> Vec<Value> {
    let menu = Menu {
        name,
        label,
        placeholder: "Select Monitors",
        hint,
        takes_several: true,
        is_optional: true,
    };
    let Some(field) = menu.of(monitors) else {
        return Vec::new();
    };
    let status = Menu {
        name: "monitorStatus",
        label: "Change Monitor Status to",
        placeholder: "Select Monitor Status",
        hint: status_hint,
        takes_several: false,
        is_optional: true,
    };
    [Some(field), status.of(statuses)]
        .into_iter()
        .flatten()
        .collect()
}

fn labels_field(labels: &ChoiceList, product_name: &str) -> Option<Value> {
    let hint = hint_of(None, labels, "labels", product_name);
    let menu = Menu {
        name: "labels",
        label: "Labels",
        placeholder: "Select Labels",
        hint: hint.as_deref(),
        takes_several: true,
        is_optional: true,
    };
    menu.of(labels)
}

fn incident_view(product_name: &str, form: &IncidentForm, origin: &FormOrigin) -> Value {
    let mut blocks = Vec::new();
    if let Some(alert) = &form.alert {
        let line = PostBlock::Markdown(alert.line().into_string());
        blocks.extend(slack_blocks_of(&[line]));
    }
    let title = "Incident Title";
    let title_box = text_box_of(title, false, MAX_INCIDENT_TITLE_LENGTH, &form.title);
    blocks.push(input("incidentTitle", title, None, false, title_box));
    let description = "Incident Description";
    blocks.push(input(
        "incidentDescription",
        description,
        None,
        false,
        text_box(description, true),
    ));
    let severity = Menu {
        name: "incidentSeverity",
        label: "Incident Severity",
        placeholder: "Select Incident Severity",
        hint: None,
        takes_several: false,
        is_optional: false,
    };
    blocks.extend(severity.of(&form.severities));
    if form.asks_for_resources {
        blocks.push(resources_field(product_name, form));
    }
    let hint = Some(IncidentForm::MONITORS_HINT);
    let hint = hint_of(hint, &form.monitors, "monitors", product_name);
    blocks.extend(monitor_fields(
        "incidentMonitors",
        "Monitors",
        hint.as_deref(),
        None,
        &form.monitors,
        &form.monitor_statuses,
    ));
    blocks.extend(form.tells_subscribers.map(subscribers_field));
    let hint = hint_of(
        form.policies_hint(),
        &form.on_call_policies,
        "on-call policies",
        product_name,
    );
    let policies = Menu {
        name: "onCallDutyPolicies",
        label: "Execute On-Call Policies",
        placeholder: "Select on-call policies to execute when this incident is created",
        hint: hint.as_deref(),
        takes_several: true,
        is_optional: !form.needs_a_policy,
    };
    blocks.extend(policies.of(&form.on_call_policies));
    blocks.extend(labels_field(&form.labels, product_name));

    let declared_from = form.alert.as_ref().map(|alert| alert.value());
    modal(
        SUBMIT_INCIDENT,
        "New Incident",
        "Submit",
        &origin.write(&declared_from.unwrap_or_default()),
        &blocks,
    )
}

/// The resources, which Slack asks OneUptime for as somebody types. It starts with the alert's.
fn resources_field(product_name: &str, form: &IncidentForm) -> Value {
    let mut element = json!({
        "type": "multi_external_select",
        "placeholder": plain(IncidentForm::RESOURCES_PLACEHOLDER),
        "min_query_length": 0,
        "max_selected_items": MAX_PICKS,
    });
    let alert = form.alert.as_ref();
    let picked: Vec<Value> = alert
        .into_iter()
        .flat_map(|alert| &alert.resources)
        .map(|resource| option(&resource.title(), &resource.value()))
        .collect();
    // Slack refuses an empty list.
    if !picked.is_empty() {
        element["initial_options"] = json!(picked);
    }
    let hint = form.resources_hint(product_name);
    input(
        RESOURCES,
        "Affected Resources",
        hint.as_deref(),
        true,
        element,
    )
}

/// "Notify Status Page Subscribers". Left unticked it is an answer too, so that it is optional.
fn subscribers_field(is_ticked: bool) -> Value {
    let choice = option(IncidentForm::SUBSCRIBERS_BOX, "value");
    let mut element = json!({ "type": "checkboxes", "options": [&choice] });
    if is_ticked {
        element["initial_options"] = json!([&choice]);
    }
    input(
        "notifyStatusPageSubscribers",
        IncidentForm::SUBSCRIBERS_LABEL,
        Some(IncidentForm::subscribers_question(is_ticked)),
        true,
        element,
    )
}

fn maintenance_view(product_name: &str, form: &MaintenanceForm, origin: &FormOrigin) -> Value {
    let title_box = text_box_of(
        "Scheduled Maintenance Title",
        false,
        MAX_MAINTENANCE_TITLE_LENGTH,
        &form.title,
    );
    let description_box = text_box("Scheduled Maintenance Description", true);
    let time = || json!({ "type": "datetimepicker" });
    let mut blocks = vec![
        input(
            "scheduledMaintenanceTitle",
            "Event Title",
            None,
            false,
            title_box,
        ),
        input(
            "scheduledMaintenanceDescription",
            "Event Description",
            None,
            false,
            description_box,
        ),
        input(STARTS_AT, "Start Date and Time", None, false, time()),
        input(ENDS_AT, "End Date and Time", None, false, time()),
    ];
    blocks.extend(monitor_fields(
        "scheduledMaintenanceMonitors",
        "Monitors affected",
        hint_of(None, &form.monitors, "monitors", product_name).as_deref(),
        Some("Select the status you want to change the monitor to when the event starts."),
        &form.monitors,
        &form.monitor_statuses,
    ));
    blocks.extend(labels_field(&form.labels, product_name));
    modal(
        SUBMIT_MAINTENANCE,
        "New Maintenance Event",
        "Submit",
        &origin.write(""),
        &blocks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_planned_ahead() {
        let now = 1_766_534_400;
        let in_an_hour = json!(now + 3_600);
        for (starts_at, ends_at, wrong) in [
            (in_an_hour.clone(), json!(now + 7_200), vec![]),
            // Picked for now, a while ago.
            (json!(now - 240), in_an_hour.clone(), vec![]),
            (
                json!(now - 600),
                json!(now),
                vec![
                    (
                        STARTS_AT,
                        "This is in the past. Pick a start in the future.",
                    ),
                    (ENDS_AT, "This is in the past. Pick an end in the future."),
                ],
            ),
            (
                in_an_hour.clone(),
                in_an_hour.clone(),
                vec![(ENDS_AT, "Pick an end after the start.")],
            ),
            (in_an_hour, json!(null), vec![(ENDS_AT, "Pick an end.")]),
        ] {
            let sent = Row::from_iter([
                (STARTS_AT.to_owned(), starts_at),
                (ENDS_AT.to_owned(), ends_at),
            ]);
            let now = DateTime::from_timestamp(now, 0).unwrap_or_default();
            let told = times_of(&sent, now).err().unwrap_or_default();
            let told: Vec<(&str, &str)> = told
                .iter()
                .map(|(field, problem)| (*field, problem.as_str()))
                .collect();
            assert_eq!(told, wrong);
        }
    }

    #[test]
    fn a_field_says_what_its_list_leaves_out() {
        let list = |total| ChoiceList {
            choices: Vec::new(),
            total,
        };
        let hint = |hint, total| hint_of(hint, &list(total), "monitors", "Acme Ops");
        let left_out = "Showing the first 0 of 3 monitors, by name. You can add others in Acme Ops once it is created.";
        assert_eq!(hint(None, 0), None);
        assert_eq!(hint(Some("Pick one."), 0).as_deref(), Some("Pick one."));
        assert_eq!(hint(None, 3).as_deref(), Some(left_out));
        assert_eq!(
            hint(Some("Pick one."), 3),
            Some(format!("Pick one. {left_out}"))
        );
    }
}
