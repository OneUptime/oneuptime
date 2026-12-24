//! What the model is told of each action, and what each takes.

use serde_json::{json, Value};

use super::subject::Subject;
use super::{affected_resources, new_records, RecordAction};

pub(super) fn description(action: RecordAction) -> &'static str {
    match action {
        RecordAction::Create(Subject::Incident) => "Declare (create) a new incident in this project. Provide a clear title and a description of the problem. Optionally set the severity by name (must match an existing incident severity); otherwise the project's first-defined severity is used. Link it to the infrastructure and services it is about with affectedResources: OneUptime AI investigates and fixes what an incident is linked to, and nothing else. Asked from a resource's page (a host, a cluster, a database, a service, ...), the incident is linked to that resource unless you pass affectedResources yourself; pass an empty list to link nothing. To write up an incident that already happened, at the user's word, set initialState: it then pages nobody. Use this when the user asks you to open, declare or create an incident.",
        RecordAction::Create(Subject::Alert) => "Raise (create) a new alert in this project, as the dashboard's Create Alert does: for something the team should look into that is not, or not yet, an outage users feel, such as a host's memory running high or an error rate creeping up. For an outage or a problem users feel, declare an incident with create_incident instead; when the user names one, create that one. Provide a clear title and a description of what you found. Optionally set the severity by name (must match an existing alert severity); otherwise the project's first-defined alert severity is used. Link it to the infrastructure and services it is about with affectedResources: OneUptime AI investigates and fixes what an alert is linked to, and nothing else. Asked from a resource's page (a host, a cluster, a database, a service, ...), the alert is linked to that resource unless you pass affectedResources yourself; pass an empty list to link nothing. An alert is raised once, now: it is not a rule and watches nothing.",
        RecordAction::Acknowledge(Subject::Incident) => "Acknowledge an incident (move it to the acknowledged state) by its incidentId. Find the incidentId with query_incidents first.",
        RecordAction::Acknowledge(Subject::Alert) => "Acknowledge an alert (move it to the acknowledged state) by its alertId. Find the alertId with query_alerts first.",
        RecordAction::Resolve(Subject::Incident) => "Resolve an incident (move it to the resolved state) by its incidentId. Find the incidentId with query_incidents first.",
        RecordAction::Resolve(Subject::Alert) => "Resolve an alert (move it to the resolved state) by its alertId. Find the alertId with query_alerts first.",
        RecordAction::Link(Subject::Incident) => "Link an existing incident to the infrastructure and services it is about, as its Affected Resources do: OneUptime AI investigates and fixes what an incident is linked to. What it is linked to already stays. Name each resource in affectedResources by its OneUptime ID from query_telemetry_resources (or lookup_context for a service). incidentId defaults to the incident this conversation is about; asked from a resource's page, affectedResources defaults to that resource. When OneUptime AI found nothing to fix on the incident because it was linked to nothing, it tries again once a cluster or host it can fix is linked.",
        RecordAction::Link(Subject::Alert) => "Link an existing alert to the infrastructure and services it is about, as its Affected Resources do: OneUptime AI investigates and fixes what an alert is linked to. What it is linked to already stays. Name each resource in affectedResources by its OneUptime ID from query_telemetry_resources (or lookup_context for a service). alertId defaults to the alert this conversation is about; asked from a resource's page, affectedResources defaults to that resource. When OneUptime AI found nothing to fix on the alert because it was linked to nothing, it tries again once a cluster or host it can fix is linked.",
        RecordAction::AddNote(Subject::Incident) => "Add a PRIVATE internal note to an incident. Only the people who can see the incident in OneUptime can read its internal notes — they NEVER appear on any status page and notify NO status page subscribers. Use this for investigation findings, working notes and responder handoffs. For a customer-facing update that goes on the status page, use post_incident_status_update instead. Find the incidentId with query_incidents first.",
        RecordAction::AddNote(Subject::Alert) => "Add a PRIVATE internal note to an alert. Only the people who can see the alert in OneUptime can read its internal notes — they NEVER appear on any status page and notify NO status page subscribers. Use this for triage findings, working notes and responder handoffs on an alert. Find the alertId with query_alerts first.",
        RecordAction::PagePolicy => "Page (trigger) an on-call policy so its responders are notified about an incident. Provide the on-call policy id and the incident id it relates to. Find the policy id with query_on_call_policies and the incident id with query_incidents first. This notifies real people — only do it when clearly asked.",
        RecordAction::RunRunbook => "Start (execute) a runbook by its id, optionally linked to an incident. Use this to run a predefined remediation or diagnostic automation. Use the runbook id the user gives, or find it (and read its steps) with query_runbooks first.",
        RecordAction::PostStatusUpdate => "Post a customer-facing status update (public note) on an incident. It appears on the status page and, by default, notifies subscribers - unless subscribers were not notified when the incident was declared, in which case it stays quiet by default. A private incident takes no public notes: for one, write a private note with create_incident_note instead. Provide the incident id and the update text.",
        RecordAction::ChangeSeverity => "Change the severity of an existing incident. Provide the incident id and the new severity name (must match an existing incident severity in this project, e.g. 'SEV1', 'Critical').",
        RecordAction::StartInvestigation => "Start (enqueue) an autonomous AI investigation for one incident or alert. Use this when get_ai_investigation shows no investigation exists — the automatic gates (severity floor, dedupe window) may have skipped the subject — and the user wants an AI root cause analysis. Pass exactly one of incidentId (from query_incidents) or alertId (from query_alerts). The run is queued durably, usually completes within a few minutes, and posts a cited RCA to the subject's timeline. If an investigation is already queued/running for the subject, or one was started within the last 30 minutes, no duplicate is started and the result says so. Read the outcome with get_ai_investigation.",
        RecordAction::AddCaseNote => "Add a note to a security case's timeline, as the signed-in person: findings, a checklist, what to check next. Notes are visible to everyone who can read the case. Find the securityCaseId with query_security_cases first.",
        RecordAction::RunPlaybook => "Start one of the project's security playbooks on a security case, as the signed-in person - the way Run Playbook does on the case page. The playbook's steps run in order; a containment step (suspending an account, isolating a host) still waits for a person's approval on the case unless a Security Admin turned that off, and never acts on a protected entity. Find the IDs with query_security_cases and query_security_playbooks first.",
    }
}

/// An object with `properties`, of which `required` have to be there.
fn object(required: &[&str], properties: Value) -> Value {
    let mut schema = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

/// The argument that names an incident or an alert, and what else `schema` takes beside it.
fn on_a_record(subject: Subject, id: &str, more: &[(&str, Value)], is_required: bool) -> Value {
    let argument = subject.info().id_argument;
    let mut properties = json!({ argument: { "type": "string", "description": id } });
    let mut required = Vec::new();
    if is_required {
        required.push(argument);
    }
    for (name, schema) in more {
        properties[*name] = schema.clone();
        if is_required {
            required.push(name);
        }
    }
    object(&required, properties)
}

fn new_record(subject: Subject) -> Value {
    let noun = subject.info().noun;
    let (description, severity) = match subject {
        Subject::Incident => (
            "Markdown description of what is happening, impact and any known cause.",
            "Name of an existing incident severity (e.g. 'SEV1', 'Critical'). Defaults to the project's first-defined severity.",
        ),
        Subject::Alert => (
            "Markdown description of what you found, its impact and any known cause.",
            "Name of an existing alert severity (e.g. 'High', 'Low'). Defaults to the project's first-defined alert severity.",
        ),
    };
    object(
        &["title"],
        json!({
            "title": {
                "type": "string",
                "description": format!("Short, specific {noun} title (required)."),
            },
            "description": { "type": "string", "description": description },
            "severityName": { "type": "string", "description": severity },
            "affectedResources": affected_resources::schema(),
            "initialState": new_records::start_schema(subject),
        }),
    )
}

fn note(subject: Subject) -> Value {
    let info = subject.info();
    let noun = info.noun;
    on_a_record(
        subject,
        &format!(
            "The {noun}'s ID (required). Find it with {} first.",
            info.query_tool
        ),
        &[(
            "note",
            json!({
                "type": "string",
                "description": format!("The internal note text in markdown (required). Only the people who can see the {noun} can read it."),
            }),
        )],
        true,
    )
}

pub(super) fn input_schema(action: RecordAction) -> Value {
    match action {
        RecordAction::Create(subject) => new_record(subject),
        RecordAction::Acknowledge(subject) | RecordAction::Resolve(subject) => on_a_record(
            subject,
            &format!("The {}'s ID (required).", subject.info().noun),
            &[],
            true,
        ),
        RecordAction::Link(subject) => {
            let noun = subject.info().noun;
            on_a_record(
                subject,
                &format!("The {noun}'s ID. Defaults to the {noun} this conversation is about."),
                &[(affected_resources::ARGUMENT, affected_resources::schema())],
                false,
            )
        }
        RecordAction::AddNote(subject) => note(subject),
        RecordAction::PagePolicy => object(
            &["onCallDutyPolicyId", "incidentId"],
            json!({
                "onCallDutyPolicyId": {
                    "type": "string",
                    "description": "The on-call policy's ID to trigger (required).",
                },
                "incidentId": {
                    "type": "string",
                    "description": "The incident's ID this page relates to (required). Find it with query_incidents first.",
                },
            }),
        ),
        RecordAction::RunRunbook => object(
            &["runbookId"],
            json!({
                "runbookId": {
                    "type": "string",
                    "description": "The runbook's ID to execute (required).",
                },
                "incidentId": {
                    "type": "string",
                    "description": "Optional incident ID to link this runbook execution to. Find it with query_incidents first.",
                },
            }),
        ),
        RecordAction::PostStatusUpdate => object(
            &["incidentId", "note"],
            json!({
                "incidentId": {
                    "type": "string",
                    "description": "The incident's ID (required).",
                },
                "note": {
                    "type": "string",
                    "description": "The customer-facing update text in markdown (required).",
                },
                "notifySubscribers": {
                    "type": "boolean",
                    "description": "Whether to notify status page subscribers. Defaults to true, or to false when subscribers were not notified when the incident was declared.",
                },
            }),
        ),
        RecordAction::ChangeSeverity => object(
            &["incidentId", "severityName"],
            json!({
                "incidentId": {
                    "type": "string",
                    "description": "The incident's ID (required).",
                },
                "severityName": {
                    "type": "string",
                    "description": "Name of an existing incident severity (required).",
                },
            }),
        ),
        RecordAction::StartInvestigation => object(
            &[],
            json!({
                "incidentId": {
                    "type": "string",
                    "description": "The incident's ID to investigate (find it with query_incidents). Pass exactly one of incidentId or alertId.",
                },
                "alertId": {
                    "type": "string",
                    "description": "The alert's ID to investigate (find it with query_alerts). Pass exactly one of incidentId or alertId.",
                },
            }),
        ),
        RecordAction::AddCaseNote => object(
            &["securityCaseId", "note"],
            json!({
                "securityCaseId": {
                    "type": "string",
                    "description": "The case's ID (required).",
                },
                "note": {
                    "type": "string",
                    "description": "The note, in markdown (required).",
                },
            }),
        ),
        RecordAction::RunPlaybook => object(
            &["securityCaseId", "securityPlaybookId"],
            json!({
                "securityCaseId": {
                    "type": "string",
                    "description": "The case to run it on (required).",
                },
                "securityPlaybookId": {
                    "type": "string",
                    "description": "The playbook to run (required).",
                },
            }),
        ),
    }
}
