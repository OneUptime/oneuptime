//! `incident` and `maintenance` typed to the bot in Microsoft Teams: the cards they open, and
//! what becomes of a sent one (Node's `MicrosoftTeamsCreateCommands`,
//! `MicrosoftTeamsIncidentActions` and `MicrosoftTeamsScheduledMaintenanceActions`). What is
//! asked and made, both chats share: [`crate::chat_create`].

use chrono::{TimeDelta, Utc};
use ou_markdown::utf16_len;
use serde_json::{json, Map, Value};

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::search::dataset_of;
use crate::chat_create::{
    instead, ChoiceList, Created, Creates, IncidentForm, MaintenanceForm, SubmittedIncident,
    SubmittedMaintenance, MAX_INCIDENT_TITLE_LENGTH, MAX_MAINTENANCE_TITLE_LENGTH,
};
use crate::chat_members::ChatRefusal;
use crate::chat_reader::ChatReader;
use crate::teams::answer_card::card_of;
use crate::teams::card_choices::{choice_set, fit_lists, not_shown, note};
use crate::teams::time_zone::{zone_of_sender, CardZone};
use crate::teams::TeamsError;

/// What the cards' buttons send. Node's cards send the same, with the same fields.
pub(super) const SUBMIT_INCIDENT: &str = "SubmitNewIncident";
pub(super) const SUBMIT_MAINTENANCE: &str = "SubmitNewScheduledMaintenance";

/// What the button carries of the alert an incident is declared from.
const DECLARED_FROM: &str = "declaredFrom";

/// What it carries of the zone an event's times are asked in.
const TIMEZONE: &str = "timezone";

/// A start picked for "now" may have gone by while the card was filled in.
const START_MAY_BE_PAST_BY: TimeDelta = TimeDelta::minutes(5);

/// Posts the card that declares an incident.
pub(super) async fn open_incident(
    reader: &ChatReader<'_>,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    title: &str,
) -> Result<(), ChatRefusal> {
    let channel_id = message.text_at("/channelData/channel/id");
    let form = reader
        .incident_form(title, channel_id.unwrap_or_default())
        .await?;
    let mut lengths = vec![form.monitors.choices.len(), form.labels.choices.len()];
    // A policy that has to be picked is never left off.
    if !form.needs_a_policy {
        lengths.push(form.on_call_policies.choices.len());
    }
    let posted = place.post_form("Create New Incident", |size| {
        fit_lists(lengths.clone(), size, |shown| {
            incident_card(reader, &form, shown)
        })
    });
    let refused = |error| not_taken(reader, Creates::Incident, &error);
    posted.await.map_err(refused)
}

/// The card that declares an incident, sent.
pub(super) async fn submit_incident(
    reader: &ChatReader<'_>,
    place: &TeamsPlace<'_>,
    sent: &Map<String, Value>,
) -> Result<(), ChatRefusal> {
    let declared_from = sent.get(DECLARED_FROM).and_then(Value::as_str);
    let incident = SubmittedIncident::read(sent, declared_from.unwrap_or_default());
    place.show_typing().await;
    let created = reader.declare_incident(&incident).await?;
    tell(place, &created).await;
    Ok(())
}

/// Posts the card that plans a maintenance event.
pub(super) async fn open_maintenance(
    reader: &ChatReader<'_>,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    title: &str,
) -> Result<(), ChatRefusal> {
    let form = reader.maintenance_form(title).await?;
    let zone = zone_of_sender(&message.activity).map(|zone| CardZone::Named(zone).name());
    let lengths = vec![form.monitors.choices.len(), form.labels.choices.len()];
    let posted = place.post_form("Create New Scheduled Maintenance", |size| {
        fit_lists(lengths.clone(), size, |shown| {
            maintenance_card(reader, &form, zone.as_deref(), shown)
        })
    });
    let refused = |error| not_taken(reader, Creates::Maintenance, &error);
    posted.await.map_err(refused)
}

/// The card that plans a maintenance event, sent.
pub(super) async fn submit_maintenance(
    reader: &ChatReader<'_>,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    sent: &Map<String, Value>,
) -> Result<(), ChatRefusal> {
    let refuse = |why: &str| {
        Err(ChatRefusal::Said(format!(
            "Unable to create scheduled maintenance: {why}"
        )))
    };
    let field = |name: &str| sent.get(name).and_then(Value::as_str).unwrap_or_default();
    let is_missing = [
        "scheduledMaintenanceTitle",
        "scheduledMaintenanceDescription",
        "startDate",
        "startTime",
        "endDate",
        "endTime",
    ]
    .iter()
    .any(|name| field(name).trim().is_empty());
    if is_missing {
        return refuse(
            "missing required fields (title, description, start date/time, or end date/time).",
        );
    }
    let zone = CardZone::of(&message.activity, sent.get(TIMEZONE));
    let starts_at = zone.moment(field("startDate"), field("startTime"));
    let ends_at = zone.moment(field("endDate"), field("endTime"));
    let Some((starts_at, ends_at)) = starts_at.zip(ends_at) else {
        return refuse("the start or end date and time could not be read. Please pick them again.");
    };
    let now = Utc::now();
    if now.signed_duration_since(starts_at) > START_MAY_BE_PAST_BY {
        let starts_at = zone.show(starts_at);
        return refuse(&format!("the start time ({starts_at}) is in the past."));
    }
    let starts_at = starts_at.max(now);
    if ends_at <= starts_at {
        let (starts_at, ends_at) = (zone.show(starts_at), zone.show(ends_at));
        return refuse(&format!(
            "the end time ({ends_at}) must be after the start time ({starts_at})."
        ));
    }
    let event = SubmittedMaintenance::read(sent, starts_at, ends_at);
    if utf16_len(&event.title) > MAX_MAINTENANCE_TITLE_LENGTH {
        return refuse(&format!(
            "the title can be at most {MAX_MAINTENANCE_TITLE_LENGTH} characters."
        ));
    }
    let by_the_clock = match zone {
        CardZone::Named(_) => None,
        CardZone::Offset(_) => Some(format!(
            "Microsoft Teams did not say which time zone you are in, so these times were read at your current offset, {}. If daylight saving time changes before then, check them in {}.",
            zone.name(),
            reader.product_name
        )),
    };
    place.show_typing().await;
    let created = reader
        .plan_maintenance(&event, by_the_clock.as_deref())
        .await?;
    tell(place, &created).await;
    Ok(())
}

/// Tells what was made, and takes the card away, so that nobody makes it twice.
async fn tell(place: &TeamsPlace<'_>, created: &Created) {
    place.answer(&created.confirmation, &[]).await;
    place.remove_pressed_card().await;
    if let Some(left_out) = &created.left_out {
        place.answer(left_out, &[]).await;
    }
}

/// Why there is no card that Microsoft Teams refused.
fn not_taken(reader: &ChatReader<'_>, creates: Creates, error: &TeamsError) -> ChatRefusal {
    let (what, product) = (creates.what(), reader.product_name);
    tracing::warn!(%error, "Microsoft Teams did not take the card to create {what}.");
    let why = match error {
        _ if error.is_message_too_large() => format!(
            "refused it as too large, even without the lists of {}",
            creates.lists()
        ),
        TeamsError::Api {
            status_code, code, ..
        } => match code {
            Some(code) => format!("did not accept it ({status_code} {code})"),
            None => format!("did not accept it ({status_code})"),
        },
        _ => "did not accept it".to_owned(),
    };
    let instead = instead(reader.create_page(creates));
    ChatRefusal::Unavailable(format!(
        "Sorry, I couldn't open the form to create {what}: Microsoft Teams {why}. You can create it in {product} {instead}"
    ))
}

/// A card's form while it is drawn.
struct FormCard<'a> {
    reader: &'a ChatReader<'a>,
    creates: Creates,
    body: Vec<Value>,
    /// Whether a list leaves something out.
    is_cut: bool,
}

impl<'a> FormCard<'a> {
    fn new(reader: &'a ChatReader<'a>, creates: Creates, title: &str) -> Self {
        let title = json!({
            "type": "TextBlock", "text": title, "size": "Large", "weight": "Bolder",
        });
        Self {
            reader,
            creates,
            body: vec![title],
            is_cut: false,
        }
    }

    /// A list of which any number may be picked: whether it shows a choice.
    fn list(&mut self, id: &str, label: &str, list: &ChoiceList, shown: usize) -> bool {
        let Some(mut field) = choice_set(id, label, list, shown) else {
            return false;
        };
        field["isMultiSelect"] = json!(true);
        self.body.push(field);
        true
    }

    /// Says how many of a list the card leaves out.
    fn say_left_out(&mut self, list: &ChoiceList, shown: usize, what: &str) {
        if let Some(left_out) = not_shown(list, shown, what) {
            let record = match self.creates {
                Creates::Incident => "incident",
                Creates::Maintenance => "event",
            };
            let product = self.reader.product_name;
            self.is_cut = true;
            self.body.push(note(&format!(
                "{left_out} You can add them to the {record} in {product} after it is created."
            )));
        }
    }

    /// The labels, the last list of each card.
    fn labels(&mut self, labels: &ChoiceList, shown: usize) {
        self.list("labels", "Labels (Optional)", labels, shown);
        self.say_left_out(labels, shown, "labels");
    }

    /// The card, with its button and what the button sends beside the fields.
    fn with_button(self, title: &str, sends: &Value) -> Value {
        let mut actions = vec![json!({ "type": "Action.Submit", "title": title, "data": sends })];
        if let Some(page) = self
            .reader
            .create_page(self.creates)
            .filter(|_| self.is_cut)
        {
            actions.push(json!({
                "type": "Action.OpenUrl",
                "title": format!("Create in {}", self.reader.product_name),
                "url": page,
            }));
        }
        card_of(self.body, actions)
    }
}

/// A field that has to be filled in.
fn required(kind: &str, id: &str, label: &str) -> Value {
    json!({ "type": kind, "id": id, "label": label, "isRequired": true })
}

fn title_field(id: &str, label: &str, placeholder: &str, max_length: usize, title: &str) -> Value {
    let mut field = required("Input.Text", id, label);
    field["placeholder"] = json!(placeholder);
    field["maxLength"] = json!(max_length);
    if !title.is_empty() {
        field["value"] = json!(title);
    }
    field
}

fn description_field(id: &str, label: &str, placeholder: &str) -> Value {
    let mut field = required("Input.Text", id, label);
    field["placeholder"] = json!(placeholder);
    field["isMultiline"] = json!(true);
    field
}

/// What the monitors of a record are changed to, once monitors are picked.
fn monitor_status_field(statuses: &ChoiceList) -> Option<Value> {
    let label = "Change Monitor Status To (Optional)";
    choice_set("monitorStatus", label, statuses, usize::MAX)
}

/// The card, with the first `shown` monitors, labels and on-call policies. Without a number of
/// policies it shows them all.
fn incident_card(reader: &ChatReader<'_>, form: &IncidentForm, shown: &[usize]) -> Value {
    let shown = |list: usize, all: &ChoiceList| {
        let shown = shown.get(list).copied();
        shown.unwrap_or(all.choices.len())
    };
    let monitors = shown(0, &form.monitors);
    let labels = shown(1, &form.labels);
    let policies = shown(2, &form.on_call_policies);

    let mut card = FormCard::new(reader, Creates::Incident, "Create New Incident");
    if let Some(alert) = &form.alert {
        let line = alert.line();
        let line = json!({ "type": "TextBlock", "text": line.as_str(), "wrap": true });
        card.body.push(line);
    }
    card.body.extend([
        title_field(
            "incidentTitle",
            "Incident Title",
            "Enter incident title",
            MAX_INCIDENT_TITLE_LENGTH,
            &form.title,
        ),
        description_field(
            "incidentDescription",
            "Incident Description",
            "Enter incident description",
        ),
    ]);
    let severity = choice_set(
        "incidentSeverity",
        "Incident Severity",
        &form.severities,
        usize::MAX,
    );
    if let Some(mut severity) = severity {
        severity["isRequired"] = json!(true);
        card.body.push(severity);
    }
    if form.asks_for_resources {
        card.body.push(resources_field(reader, form));
        let hint = form.resources_hint(reader.product_name);
        card.body.extend(hint.as_deref().map(note));
    }

    let label = "Affected Monitors (Optional)";
    let lists_monitors = card.list("incidentMonitors", label, &form.monitors, monitors);
    if lists_monitors {
        card.body.push(note(IncidentForm::MONITORS_HINT));
    }
    card.say_left_out(&form.monitors, monitors, "monitors");
    if lists_monitors {
        card.body
            .extend(monitor_status_field(&form.monitor_statuses));
    }

    if let Some(is_ticked) = form.tells_subscribers {
        card.body.extend([
            json!({
                "type": "Input.Toggle",
                "id": "notifyStatusPageSubscribers",
                "label": IncidentForm::SUBSCRIBERS_LABEL,
                "title": IncidentForm::SUBSCRIBERS_BOX,
                "value": is_ticked.to_string(),
                "valueOn": "true",
                "valueOff": "false",
                "wrap": true,
            }),
            note(IncidentForm::subscribers_question(is_ticked)),
        ]);
    }

    let label = if form.needs_a_policy {
        "Execute On-Call Policies"
    } else {
        "Execute On-Call Policies (Optional)"
    };
    if card.list(
        "onCallDutyPolicies",
        label,
        &form.on_call_policies,
        policies,
    ) {
        if let Some(field) = card.body.last_mut().filter(|_| form.needs_a_policy) {
            field["isRequired"] = json!(true);
            field["errorMessage"] = json!(IncidentForm::PICK_A_POLICY);
        }
        card.body.extend(form.policies_hint().map(note));
    }
    card.say_left_out(&form.on_call_policies, policies, "on-call policies");
    card.labels(&form.labels, labels);

    let mut sends = json!({ "action": SUBMIT_INCIDENT });
    if let Some(alert) = &form.alert {
        sends[DECLARED_FROM] = json!(alert.value());
    }
    card.with_button("Create Incident", &sends)
}

/// The field that searches as somebody types ([`super::search`]). It starts with the alert's.
fn resources_field(reader: &ChatReader<'_>, form: &IncidentForm) -> Value {
    let alert = form.alert.as_ref();
    let resources = alert.map(|alert| alert.resources.as_slice());
    let resources = resources.unwrap_or_default();
    let choices: Vec<Value> = resources
        .iter()
        .map(|resource| json!({ "title": resource.title(), "value": resource.value() }))
        .collect();
    let mut field = json!({
        "type": "Input.ChoiceSet",
        "id": "affectedResources",
        "label": "Affected Resources (Optional)",
        "placeholder": IncidentForm::RESOURCES_PLACEHOLDER,
        "style": "filtered",
        "isMultiSelect": true,
        "choices": choices,
        "choices.data": {
            "type": "Data.Query",
            "dataset": dataset_of(reader.member.project_id),
        },
    });
    if !resources.is_empty() {
        let picked: Vec<String> = resources.iter().map(|resource| resource.value()).collect();
        field["value"] = json!(picked.join(","));
    }
    field
}

/// The card, with the first `shown` monitors and labels. `zone` is whose clocks it asks in.
fn maintenance_card(
    reader: &ChatReader<'_>,
    form: &MaintenanceForm,
    zone: Option<&str>,
    shown: &[usize],
) -> Value {
    let shown = |list: usize| shown.get(list).copied().unwrap_or_default();
    let (monitors, labels) = (shown(0), shown(1));
    let asked_in = zone.map_or_else(
        || "Start and end times are in the time zone Microsoft Teams reports for you, or in UTC if it does not report one.".to_owned(),
        |zone| format!("Start and end times are in {zone}."),
    );
    let title = "Create New Scheduled Maintenance";
    let mut card = FormCard::new(reader, Creates::Maintenance, title);
    card.body.extend([
        title_field(
            "scheduledMaintenanceTitle",
            "Event Title",
            "Enter maintenance event title",
            MAX_MAINTENANCE_TITLE_LENGTH,
            &form.title,
        ),
        description_field(
            "scheduledMaintenanceDescription",
            "Event Description",
            "Enter maintenance event description",
        ),
        note(&asked_in),
        required("Input.Date", "startDate", "Start Date"),
        required("Input.Time", "startTime", "Start Time"),
        required("Input.Date", "endDate", "End Date"),
        required("Input.Time", "endTime", "End Time"),
    ]);
    let id = "scheduledMaintenanceMonitors";
    let label = "Affected Monitors (Optional)";
    let lists_monitors = card.list(id, label, &form.monitors, monitors);
    card.say_left_out(&form.monitors, monitors, "monitors");
    if lists_monitors {
        card.body
            .extend(monitor_status_field(&form.monitor_statuses));
    }
    card.labels(&form.labels, labels);

    let mut sends = json!({ "action": SUBMIT_MAINTENANCE });
    if let Some(zone) = zone {
        sends[TIMEZONE] = json!(zone);
    }
    card.with_button("Create Maintenance Event", &sends)
}
