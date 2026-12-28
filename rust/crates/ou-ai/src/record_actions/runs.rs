//! Starting what answers an incident: paging an on-call policy about it, and running a
//! runbook, for an incident or on its own.

use chrono::Utc;
use ou_db_pg::record_privacy;
use ou_db_pg::{InteractionProps, PgRow};
use ou_model_hooks::runbook_access::{check_may_run_for, check_may_start};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::subject::Subject;
use super::{
    answer, bad_data, columns, create_as_person, name_of, optional_id, read_one, required_id,
    signed_in,
};
use crate::auto_remediation::runbook_start::{start_runbook, RunbookStart};
use crate::setup_actions::cards::{ActionCard, LinePart};
use crate::setup_actions::reads::{row_flag, row_id};
use crate::setup_actions::words::{text, Sentence};
use crate::setup_actions::{ActionFailure, ActionResult, SetupActionContext};

/// Pages the policy's responders about the incident, as the person: the run the Dashboard's
/// Execute On-Call Policy makes, held to their permission to execute on-call policies, their
/// read of the policy and, for a private incident, the permissions of its owners.
pub(super) async fn page_policy(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let policy_id = required_id(
        args,
        "onCallDutyPolicyId",
        "onCallDutyPolicyId is required. Use query tools to find it first.",
    )?;
    let subject = Subject::Incident;
    let incident_id = subject.named_in(args)?;
    let select = columns(&["_id", "name", "isArchived"]);
    let policy = read_one(ctx, "OnCallDutyPolicy", policy_id, &select, &ctx.props)
        .await?
        .ok_or_else(|| bad_data("On-call policy not found (or you do not have access to it)."))?;
    let name = name_of(&policy);
    // An archived policy's run pages nobody, and says so where the person who asked does not
    // look.
    if row_flag(&policy, "isArchived") {
        return Err(bad_data(format!(
            "On-call policy \"{name}\" is archived, so it pages no one. Unarchive it first, or page a different policy."
        )));
    }
    let incident = subject.read(ctx, incident_id, &[]).await?;
    let mut run = PgRow::new();
    run.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    run.insert(
        "onCallDutyPolicyId".to_string(),
        json!(policy_id.to_string()),
    );
    run.insert(
        "triggeredByIncidentId".to_string(),
        json!(incident_id.to_string()),
    );
    run.insert(
        "userNotificationEventType".to_string(),
        json!("Incident Created"),
    );
    create_as_person(ctx, "OnCallDutyPolicyExecutionLog", run).await?;

    let number = incident.plain_number();
    Ok(answer(
        &[format!(
            "Paged on-call policy \"{name}\" for incident {number} (\"{}\"). Responders are being notified.",
            incident.title()
        )],
        &[
            ("onCallPolicy", json!(name)),
            ("incidentNumber", json!(incident.number())),
            ("incidentTitle", json!(incident.title())),
        ],
        Sentence::of(
            "Paged \"{{policy}}\" for incident {{incident}}",
            vec![("policy", text(name)), ("incident", text(number))],
        ),
        Some(subject.view(incident_id)),
        ActionCard {
            title: "On-call paged",
            heading: if name.is_empty() {
                "On-call policy".to_string()
            } else {
                name.to_string()
            },
            kind: "On-call policy",
            line: vec![LinePart::Sentence(Sentence::of(
                "Paged for incident {{incident}}",
                vec![("incident", text(incident.shown_number()))],
            ))],
            facts: None,
            link: Some(subject.view(incident_id)),
            test_page: None,
        },
    ))
}

/// A runbook's name, when the person may read it: a permission to start runs reaches runbooks
/// it does not show, and a name that cannot be read never stands in the way of a run.
async fn readable_name(ctx: &SetupActionContext, runbook_id: Uuid) -> Option<String> {
    let select = columns(&["_id", "name"]);
    let runbook = read_one(ctx, "Runbook", runbook_id, &select, &ctx.props)
        .await
        .ok()
        .flatten()?;
    Some(name_of(&runbook).to_string()).filter(|name| !name.is_empty())
}

/// Starts the runbook, as the Dashboard's Run Runbook does.
pub(super) async fn run_runbook(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let runbook_id = required_id(
        args,
        "runbookId",
        "runbookId is required. Use query tools to find it first.",
    )?;
    let user_id = signed_in(ctx, "run a runbook")?;
    let incident_id = optional_id(args, "incidentId")?;
    // Read as OneUptime and matched to the project: whether the person may start it is asked
    // right after, and a permission to start runs may reach a runbook it does not show.
    let root = InteractionProps::root();
    let runbook = read_one(
        ctx,
        "Runbook",
        runbook_id,
        &columns(&["_id", "projectId"]),
        &root,
    )
    .await?;
    if runbook.and_then(|row| row_id(&row, "projectId")) != Some(ctx.project_id) {
        return Err(bad_data("Runbook not found."));
    }
    check_may_start(&ctx.service, ctx.project_id, runbook_id, &ctx.props).await?;
    // It runs only for an incident the person reads, and for a private one only where its
    // owners let them run runbooks.
    let incident = match incident_id {
        Some(id) => {
            let incident = Subject::Incident.read(ctx, id, &[]).await?;
            check_may_run_for(&ctx.service, record_privacy::INCIDENT, id, &ctx.props).await?;
            Some(incident)
        }
        None => None,
    };
    let started = start_runbook(
        &ctx.pool,
        None,
        RunbookStart {
            project_id: ctx.project_id,
            runbook_id,
            incident_id,
            alert_id: None,
            trigger_type: "AI",
            trigger_details: Map::new(),
            triggered_by_user_id: Some(user_id),
            inputs: Map::new(),
            records: Some(&ctx.service),
        },
        Utc::now(),
    )
    .await
    .map_err(|error| ActionFailure::Failed(format!("the runbook could not be started: {error}")))?;

    let name = readable_name(ctx, runbook_id).await;
    let label = match &name {
        Some(name) => format!("runbook \"{name}\""),
        None => format!("runbook {runbook_id}"),
    };
    let execution_id = started
        .map_err(|refusal| bad_data(format!("Could not start {label}. {refusal}")))?
        .execution_id;
    let shown_name = name.as_deref().unwrap_or_default();
    Ok(answer(
        &[format!("Started {label}. Execution is scheduled.")],
        &[
            ("runbook", json!(shown_name)),
            ("runbookId", json!(runbook_id.to_string())),
            ("executionId", json!(execution_id.to_string())),
        ],
        match &name {
            Some(name) => Sentence::of(
                "Started runbook \"{{name}}\"",
                vec![("name", text(name.as_str()))],
            ),
            None => Sentence::of(
                "Started runbook {{id}}",
                vec![("id", text(runbook_id.to_string()))],
            ),
        },
        incident_id.map(|id| Subject::Incident.view(id)),
        ActionCard {
            title: "Runbook started",
            heading: name.unwrap_or_else(|| "Runbook".to_string()),
            kind: "Runbook",
            line: vec![LinePart::Sentence(match &incident {
                Some(incident) => Sentence::of(
                    "Run started for incident {{incident}}",
                    vec![("incident", text(incident.shown_number()))],
                ),
                None => Sentence::plain("Run started"),
            })],
            facts: None,
            link: None,
            test_page: None,
        },
    ))
}
