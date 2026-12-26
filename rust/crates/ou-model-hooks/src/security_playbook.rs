//! Hooks for `SecurityPlaybook` (Node's `SecurityPlaybookService`): who may let a containment
//! step run without approval, and the steps held to the product and the project.
//!
//! - THE APPROVAL RULE: a containment step - one that cuts somebody or something off, such as
//!   suspending an account or containing a host - waits for a person's approval unless a Security
//!   Admin (or a Project Owner or Admin) saved it with Needs Approval off. Such a step is stamped
//!   with who did, and when (`approvalTurnedOff`); a stamp a write sends is never taken as it is.
//!   Anyone else may save a playbook whose containment step a Security Admin let run without
//!   approval, as long as that step is as it was - the same action with the same settings - and is
//!   refused when they turn approval off themselves, or change a step that has it off.
//! - A step acting through a connected product names a connection to that product: a step that
//!   suspends Okta users cannot be pointed at a CrowdStrike connection.
//! - A step that runs a runbook runs none that a block keeps whoever saves it from running
//!   ([`crate::runbook_access`]); one the playbook ran already stays.
//! - A step naming a case priority or status names one of the project's: Set status never to the
//!   status every case starts in, a status that closes a case with a verdict, and none on one that
//!   does not.
//!
//! Before any of it a playbook's own fields are cleaned, so the project check reads the ids a run
//! will act on: its steps into their clean shape ([`crate::security_playbook_steps`]), its name
//! trimmed, and its trigger, its detection source and the rules it is limited to held to their
//! values.

use crate::js;
use crate::runbook_access::check_may_have_started;
use crate::security_playbook_steps::{
    assert_blocks_expire, assert_step_conditions, assert_webhook_certificates_parse, is_valid_uuid,
    named_ids, parse_steps, read_text, step_label, PlaybookAction, PlaybookStep,
    SECURITY_CASE_VERDICTS,
};
use crate::state_order::{
    built_in_row, reached_built_in, to_state_list_row, StateListRow, SECURITY_CASE_PRIORITY,
    SECURITY_CASE_STATUS,
};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, RbacEngine, UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Who may let a containment step run without approval
/// (`TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS`).
pub const TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "SecurityAdmin"];

const fn action(
    action: &'static str,
    title: &'static str,
    is_disruptive: bool,
    connection_provider: Option<&'static str>,
) -> PlaybookAction {
    PlaybookAction {
        action,
        title,
        is_disruptive,
        connection_provider,
    }
}

/// Every action a playbook can run (`SECURITY_PLAYBOOK_ACTIONS`).
pub const PLAYBOOK_ACTIONS: [PlaybookAction; 40] = [
    action("Assign Case", "Assign the case", false, None),
    action("Set Case Priority", "Set the priority", false, None),
    action("Set Case Status", "Set the status", false, None),
    action("Add Case Note", "Add a note", false, None),
    action("Add Case Labels", "Add labels", false, None),
    action("Add Case Tasks", "Add tasks", false, None),
    action(
        "Check Threat Intel",
        "Check entities against threat intel",
        false,
        None,
    ),
    action(
        "Look Up Entity Activity",
        "Look up entity activity",
        false,
        None,
    ),
    action("Preserve Evidence", "Preserve the evidence", false, None),
    action("Email People", "Email people", false, None),
    action(
        "Notify Data Store Owners",
        "Notify data store owners",
        false,
        None,
    ),
    action("Post to Slack", "Post to Slack", false, None),
    action(
        "Post to Microsoft Teams",
        "Post to Microsoft Teams",
        false,
        None,
    ),
    action(
        "Post Status Page Announcement",
        "Post a status page announcement",
        false,
        None,
    ),
    action("Page On-Call", "Page on-call", false, None),
    action("Declare Incident", "Declare an incident", false, None),
    action(
        "Suspend Okta User",
        "Suspend the user in Okta",
        true,
        Some("okta"),
    ),
    action(
        "End Okta Sessions",
        "End the user's Okta sessions",
        true,
        Some("okta"),
    ),
    action(
        "Contain CrowdStrike Host",
        "Contain the host in CrowdStrike",
        true,
        Some("crowdstrike-falcon"),
    ),
    action(
        "Isolate Defender Device",
        "Isolate the device in Microsoft Defender",
        true,
        Some("microsoft-defender-xdr"),
    ),
    action(
        "Quarantine NeuVector Workload",
        "Quarantine the container in NeuVector",
        true,
        Some("neuvector"),
    ),
    action(
        "Disable Entra ID User",
        "Disable the user in Microsoft Entra ID",
        true,
        Some("microsoft-entra-id"),
    ),
    action(
        "Sign Out Entra ID User",
        "Sign the user out of Microsoft Entra ID",
        true,
        Some("microsoft-entra-id"),
    ),
    action(
        "Suspend Google Workspace User",
        "Suspend the user in Google Workspace",
        true,
        Some("google-workspace"),
    ),
    action(
        "Sign Out Google Workspace User",
        "Sign the user out of Google Workspace",
        true,
        Some("google-workspace"),
    ),
    action(
        "Unsuspend Okta User",
        "Unsuspend the user in Okta",
        false,
        Some("okta"),
    ),
    action(
        "Lift CrowdStrike Containment",
        "Lift containment in CrowdStrike",
        false,
        Some("crowdstrike-falcon"),
    ),
    action(
        "Release Defender Device",
        "Release the device in Microsoft Defender",
        false,
        Some("microsoft-defender-xdr"),
    ),
    action(
        "Unquarantine NeuVector Workload",
        "Release the container in NeuVector",
        false,
        Some("neuvector"),
    ),
    action(
        "Enable Entra ID User",
        "Enable the user in Microsoft Entra ID",
        false,
        Some("microsoft-entra-id"),
    ),
    action(
        "Unsuspend Google Workspace User",
        "Unsuspend the user in Google Workspace",
        false,
        Some("google-workspace"),
    ),
    action(
        "Block Data Store Public Access",
        "Block public access to data stores",
        false,
        None,
    ),
    action(
        "Revoke Data Store Sharing",
        "Revoke data store sharing",
        false,
        None,
    ),
    action("Block Address", "Block the address", true, None),
    action(
        "Lift Address Block",
        "Lift the block on the address",
        false,
        None,
    ),
    action("Send Webhook", "Send a webhook", false, None),
    action("Run Workflow", "Run a workflow", false, None),
    action("Run Runbook", "Run a runbook", false, None),
    action("Fix With AI", "Fix the code with AI", false, None),
    action("Stop Run", "Stop the run", false, None),
];

/// The action a step names, if a playbook can run it (`getSecurityPlaybookAction`).
pub fn playbook_action(name: &str) -> Option<&'static PlaybookAction> {
    PLAYBOOK_ACTIONS.iter().find(|known| known.action == name)
}

/// A playbook's steps, read into their clean shape.
fn steps_of(value: Option<&Value>) -> Result<Vec<PlaybookStep>, DbError> {
    parse_steps(value, playbook_action)
}

/// A row's stored steps; steps that no longer read count as none (`readStoredSteps`).
fn stored_steps(value: Option<&Value>) -> Vec<PlaybookStep> {
    steps_of(value).unwrap_or_default()
}

/// The runbooks `steps` run that `stored` do not: only a Run a runbook step's settings name one.
fn runbooks_added(steps: &[PlaybookStep], stored: &[PlaybookStep]) -> Vec<Uuid> {
    let run_by = |steps: &[PlaybookStep]| -> Vec<Uuid> {
        let named = steps.iter().filter_map(|step| step.config.get("runbookId"));
        named
            .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
            .collect()
    };
    let already = run_by(stored);
    let mut added = run_by(steps);
    added.retain(|runbook| !already.contains(runbook));
    added
}

/// `mayTurnOffContainmentApproval`: OneUptime, a master admin, or a caller holding one of
/// [`TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS`] with no block on any.
pub fn may_turn_off_containment_approval(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    !TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS
        .iter()
        .any(|permission| held.blocked.contains(*permission))
        && held.is_granted_any(&TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS, None)
}

/// `applyContainmentApprovalRule`: the steps as they are written, each containment step without
/// approval keeping the stamp it has when it is as it was, stamped for a caller who may turn
/// approval off, and refused for anyone else; every stamp a write sends of its own taken off.
fn apply_containment_approval_rule(
    steps: &[PlaybookStep],
    stored: &[PlaybookStep],
    props: &InteractionProps,
) -> Result<Vec<Value>, DbError> {
    let may_turn_off = may_turn_off_containment_approval(props);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let mut ruled = step.clone();
            ruled.approval_turned_off = None;
            if !step.action.is_disruptive || step.requires_approval {
                return Ok(ruled.to_value());
            }
            let kept = stored.iter().find(|candidate| candidate.id == step.id).filter(|was| {
                was.approval_turned_off.is_some()
                    && !was.requires_approval
                    && was.action.action == step.action.action
                    && was.config == step.config
            });
            if let Some(was) = kept {
                ruled.approval_turned_off = was.approval_turned_off.clone();
                return Ok(ruled.to_value());
            }
            if !may_turn_off {
                return Err(DbError::BadData(format!(
                    "{}: a containment step waits for approval. Only a Security Admin can let it run without one.",
                    step_label(index, step.action)
                )));
            }
            let mut stamp = Map::new();
            if let Some(user) = props.user_id.as_deref() {
                stamp.insert("byUserId".to_string(), json!(user));
            }
            stamp.insert("at".to_string(), json!(now));
            ruled.approval_turned_off = Some(stamp);
            Ok(ruled.to_value())
        })
        .collect()
}

/// The rows of `table_name` of `project`, read as OneUptime with `columns`.
async fn project_rows(
    ctx: &HookContext<'_>,
    table_name: &str,
    project: &str,
    extra: Map<String, Value>,
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("No table is named {table_name}.")))?;
    let mut query = extra;
    query.insert("projectId".to_string(), json!(project));
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    Ok(ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows)
}

/// `assertConnectionsFitSteps`: a step acting through a connected product names a connection to
/// that product - one of the project's, read as OneUptime (another project's is the project
/// check's to refuse).
async fn assert_connections_fit_steps(
    ctx: &HookContext<'_>,
    project: &str,
    steps: &[PlaybookStep],
) -> Result<(), DbError> {
    let named: Vec<&str> = steps
        .iter()
        .filter_map(|step| step.config.get("connectionId").and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let ids: Vec<&str> = named
        .iter()
        .copied()
        .filter(|id| is_valid_uuid(id))
        .collect();
    let connections = if ids.is_empty() {
        Vec::new()
    } else {
        project_rows(
            ctx,
            "SecurityEventConnection",
            project,
            Map::from_iter([(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            )]),
            &["_id", "name", "provider"],
        )
        .await?
    };
    for (index, step) in steps.iter().enumerate() {
        let (Some(provider), Some(connection_id)) = (
            step.action.connection_provider,
            step.config.get("connectionId").and_then(Value::as_str),
        ) else {
            continue;
        };
        let connection = connections.iter().find(|candidate| {
            candidate
                .get("_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(connection_id))
        });
        if let Some(connection) = connection {
            if connection.get("provider").and_then(Value::as_str) != Some(provider) {
                let name = connection
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "{}: the connection \"{name}\" is not a connection to the product this step acts through. Choose another.",
                    step_label(index, step.action)
                )));
            }
        }
    }
    Ok(())
}

/// The row of `rows` whose id is `id`, whatever its case.
fn row_with_id<'a>(rows: &'a [StateListRow], id: &str) -> Option<&'a StateListRow> {
    let id = id.to_ascii_lowercase();
    (!id.is_empty())
        .then(|| rows.iter().find(|row| row.id.to_ascii_lowercase() == id))
        .flatten()
}

/// `SecurityCaseStatuses.getStage`: the built-in flag a status has reached on the path - its own
/// flag (or the new status's) for one with no place - or none for no such status.
fn stage_of(statuses: &[StateListRow], id: &str) -> Option<&'static str> {
    let row = row_with_id(statuses, id)?;
    let reached = reached_built_in(&SECURITY_CASE_STATUS, statuses, row)
        .or_else(|| row.flags.first().copied());
    Some(reached.unwrap_or("isNewStatus"))
}

/// `checkStepValues` (`validateSecurityPlaybookStepValues`): each priority and status a step
/// names is one of the project's; Set status moves a case on, never to the status every case
/// starts in; a status that closes a case comes with a verdict, and one that does not keeps none.
/// The project's priorities and statuses are read only when a step names one.
async fn check_step_values(
    ctx: &HookContext<'_>,
    project: &str,
    steps: &mut [PlaybookStep],
) -> Result<(), DbError> {
    let names_a_value = steps.iter().any(|step| {
        ["priorityId", "statusId", "raisePriorityToId"]
            .iter()
            .any(|key| step.config.contains_key(*key))
    });
    if !names_a_value {
        return Ok(());
    }
    let list = |rows: Vec<PgRow>, definition| -> Vec<StateListRow> {
        rows.iter()
            .map(|row| to_state_list_row(definition, row))
            .collect()
    };
    let mut priority_columns = vec!["_id", "name", "order", "createdAt"];
    priority_columns.extend(SECURITY_CASE_PRIORITY.built_ins.iter().map(|b| b.flag));
    let mut status_columns = vec!["_id", "name", "order", "createdAt"];
    status_columns.extend(SECURITY_CASE_STATUS.built_ins.iter().map(|b| b.flag));
    let priorities = list(
        project_rows(
            ctx,
            "SecurityCasePriority",
            project,
            Map::new(),
            &priority_columns,
        )
        .await?,
        &SECURITY_CASE_PRIORITY,
    );
    let statuses = list(
        project_rows(
            ctx,
            "SecurityCaseStatus",
            project,
            Map::new(),
            &status_columns,
        )
        .await?,
        &SECURITY_CASE_STATUS,
    );
    for (index, step) in steps.iter_mut().enumerate() {
        let label = step_label(index, step.action);
        match step.action.action {
            "Set Case Priority" => {
                if row_with_id(&priorities, &read_text(&step.config, "priorityId")).is_none() {
                    return Err(DbError::BadData(format!(
                        "{label}: choose one of this project's case priorities."
                    )));
                }
            }
            "Set Case Status" => {
                let status_id = read_text(&step.config, "statusId");
                let Some(stage) = stage_of(&statuses, &status_id) else {
                    return Err(DbError::BadData(format!(
                        "{label}: choose one of this project's case statuses."
                    )));
                };
                let new_status = built_in_row(&statuses, "isNewStatus");
                if new_status.is_some_and(|new| new.id.eq_ignore_ascii_case(&status_id)) {
                    return Err(DbError::BadData(format!(
                        "{label}: every case starts in this status - choose one a case moves on to."
                    )));
                }
                // Only a status that closes the case takes a verdict.
                if stage != "isClosedStatus" {
                    step.config.remove("verdict");
                } else if !SECURITY_CASE_VERDICTS
                    .contains(&read_text(&step.config, "verdict").as_str())
                {
                    return Err(DbError::BadData(format!(
                        "{label}: a case is closed with a verdict - choose one."
                    )));
                }
            }
            "Check Threat Intel" => {
                let raise_to = read_text(&step.config, "raisePriorityToId");
                if !raise_to.is_empty() && row_with_id(&priorities, &raise_to).is_none() {
                    return Err(DbError::BadData(format!(
                        "{label}: choose one of this project's case priorities to raise the case to, or none."
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What may start a playbook (`SECURITY_PLAYBOOK_TRIGGERS`).
const TRIGGERS: [&str; 4] = [
    "Case Opened",
    "Detection Added",
    "Triaged as Likely Malicious",
    "Manual",
];

/// What a case's first detection may have come from (`SECURITY_DETECTION_SOURCES`).
const DETECTION_SOURCES: [&str; 6] = [
    "Detection Rule",
    "Threat Intel",
    "Connected Product",
    "Manual",
    "Entity Risk",
    "Data Security",
];

/// The detection rules a playbook is limited to, as a list or the JSON text of one. No rule stands
/// for every rule, so what does not name one is refused.
fn rules_it_is_for(sent: &Value) -> Result<Vec<String>, DbError> {
    let parsed: Option<Value>;
    let sent = match sent {
        Value::String(text) if js::trim(text).is_empty() => return Ok(Vec::new()),
        Value::String(text) => {
            parsed = serde_json::from_str(text).ok();
            parsed.as_ref().unwrap_or(sent)
        }
        other => other,
    };
    let problem = match sent {
        Value::Null => return Ok(Vec::new()),
        Value::Array(_) => match named_ids(Some(sent)) {
            Ok(rules) => return Ok(rules),
            Err(typed) => format!("{typed} is not the ID of a detection rule."),
        },
        _ => "Detection Rule IDs must be a list of the IDs of detection rules.".to_string(),
    };
    Err(DbError::BadData(format!(
        "{problem} Leave the list empty to run the playbook on the cases of every rule."
    )))
}

/// The cleaning that needs no other record (`SecurityPlaybookService.normalizeWrite`), before the
/// records a playbook names are held to its project: the name trimmed, the steps read into their
/// clean shape and held to the rules across the list, and the trigger and the conditions held to
/// their values. An empty choice is none.
fn normalize_write(data: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(name) = data.get("name").filter(|name| !name.is_null()) {
        let name = match name {
            Value::String(name) => js::trim(name).to_string(),
            other => other.to_string(),
        };
        if name.is_empty() {
            return Err(DbError::BadData("A playbook needs a name.".to_string()));
        }
        data.insert("name".to_string(), Value::String(name));
    }
    if let Some(steps) = data.get("steps").filter(|steps| !steps.is_null()) {
        let steps = steps_of(Some(steps))?;
        assert_step_conditions(&steps)?;
        assert_blocks_expire(&steps)?;
        assert_webhook_certificates_parse(&steps)?;
        let clean = steps.iter().map(PlaybookStep::to_value).collect();
        data.insert("steps".to_string(), Value::Array(clean));
    }
    let is_one_of =
        |value: &Value, known: &[&str]| value.as_str().is_some_and(|value| known.contains(&value));
    if data
        .get("trigger")
        .is_some_and(|trigger| !trigger.is_null() && !is_one_of(trigger, &TRIGGERS))
    {
        return Err(DbError::BadData(format!(
            "Trigger must be one of: {}.",
            TRIGGERS.join(", ")
        )));
    }
    for choice in ["minimumSecurityCasePriorityId", "detectionSource"] {
        if data.get(choice) == Some(&json!("")) {
            data.insert(choice.to_string(), Value::Null);
        }
    }
    if let Some(rules) = data
        .get("detectionRuleIds")
        .filter(|rules| !rules.is_null())
    {
        let rules = rules_it_is_for(rules)?;
        data.insert("detectionRuleIds".to_string(), json!(rules));
    }
    if data
        .get("detectionSource")
        .is_some_and(|source| !source.is_null() && !is_one_of(source, &DETECTION_SOURCES))
    {
        return Err(DbError::BadData(format!(
            "Detection source must be one of: {}.",
            DETECTION_SOURCES.join(", ")
        )));
    }
    Ok(())
}

/// The project a row or a write is in.
fn project_of(data: &Map<String, Value>) -> Option<String> {
    data.get("projectId").and_then(ou_db_pg::relation_id::read)
}

/// The hooks of `SecurityPlaybook`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SecurityPlaybookHooks;

#[async_trait]
impl ModelHooks for SecurityPlaybookHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        normalize_write(&mut create_by.data)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        normalize_write(&mut update_by.data)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project) = project_of(&create_by.data) else {
            return Err(DbError::BadData("A playbook needs a project.".to_string()));
        };
        let mut steps = steps_of(create_by.data.get("steps"))?;
        assert_connections_fit_steps(&ctx, &project, &steps).await?;
        let writes_steps = !matches!(create_by.data.get("steps"), None | Some(Value::Null));
        if writes_steps {
            let runbooks = runbooks_added(&steps, &[]);
            check_may_have_started(ctx.service, &project, &runbooks, &create_by.props).await?;
            check_step_values(&ctx, &project, &mut steps).await?;
            let ruled = apply_containment_approval_rule(&steps, &[], &create_by.props)?;
            create_by
                .data
                .insert("steps".to_string(), Value::Array(ruled));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if matches!(update_by.data.get("steps"), None | Some(Value::Null)) {
            return Ok(OnUpdate::new(update_by));
        }
        let select = Map::from_iter(
            ["_id", "projectId", "steps"]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true))),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut steps = steps_of(update_by.data.get("steps"))?;
        for project in rows.iter().filter_map(project_of) {
            assert_connections_fit_steps(&ctx, &project, &steps).await?;
        }
        // Every row's project's priorities and statuses are asked.
        for project in rows.iter().filter_map(project_of) {
            check_step_values(&ctx, &project, &mut steps).await?;
        }
        // Every row is asked, against its own stored steps.
        let mut ruled_by_row = Vec::new();
        if rows.is_empty() {
            ruled_by_row.push(apply_containment_approval_rule(
                &steps,
                &[],
                &update_by.props,
            )?);
        }
        for row in &rows {
            let stored = stored_steps(row.get("steps"));
            if let Some(project) = project_of(row) {
                let runbooks = runbooks_added(&steps, &stored);
                check_may_have_started(ctx.service, &project, &runbooks, &update_by.props).await?;
            }
            ruled_by_row.push(apply_containment_approval_rule(
                &steps,
                &stored,
                &update_by.props,
            )?);
        }
        if let Some(ruled) = ruled_by_row.into_iter().next() {
            update_by
                .data
                .insert("steps".to_string(), Value::Array(ruled));
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn normalize_write_validates_name_trigger_detection_source_and_rule_ids() -> Result<(), DbError>
    {
        let mut blank_name = row(json!({ "name": "   " }));
        assert!(normalize_write(&mut blank_name).is_err());

        let mut bad_trigger = row(json!({ "name": "PB", "trigger": "Unknown" }));
        assert!(normalize_write(&mut bad_trigger).is_err());

        let mut bad_source = row(json!({ "name": "PB", "detectionSource": "Alien" }));
        assert!(normalize_write(&mut bad_source).is_err());

        let mut valid = row(json!({
            "name": "  Contain Host  ",
            "trigger": "Case Opened",
            "minimumSecurityCasePriorityId": "",
            "detectionSource": "",
            "detectionRuleIds": "[\"11111111-1111-4111-8111-111111111111\"]"
        }));
        normalize_write(&mut valid)?;
        assert_eq!(valid["name"], json!("Contain Host"));
        assert_eq!(valid["minimumSecurityCasePriorityId"], Value::Null);
        assert_eq!(valid["detectionSource"], Value::Null);
        assert_eq!(
            valid["detectionRuleIds"],
            json!(["11111111-1111-4111-8111-111111111111"])
        );

        let mut valid_src = row(json!({
            "name": 42,
            "detectionSource": "Threat Intel",
            "detectionRuleIds": ["22222222-2222-4222-8222-222222222222"]
        }));
        normalize_write(&mut valid_src)?;
        assert_eq!(valid_src["name"], json!("42"));

        assert_eq!(
            project_of(&row(json!({ "projectId": "p1" }))).as_deref(),
            Some("p1")
        );
        Ok(())
    }

    #[test]
    fn a_playbook_is_for_the_rules_it_is_sent_or_is_refused() {
        const RULE: &str = "1a2b3c4d-1111-4111-8111-111111111111";
        const OTHER: &str = "22222222-2222-4222-8222-222222222222";
        let saved = |rules: Value| {
            let mut playbook = row(json!({ "detectionRuleIds": rules }));
            normalize_write(&mut playbook).map(|()| playbook["detectionRuleIds"].clone())
        };
        assert_eq!(saved(Value::Null), Ok(Value::Null));
        for every_rule in [
            json!([]),
            json!(""),
            json!("[]"),
            json!("null"),
            json!(["", null]),
        ] {
            assert_eq!(saved(every_rule.clone()), Ok(json!([])), "{every_rule}");
        }
        for one_rule in [
            json!([RULE]),
            json!([RULE.to_uppercase(), format!(" {RULE} ")]),
            json!([{ "_type": "ObjectID", "value": RULE }]),
            json!([{ "_id": RULE }]),
            json!(format!("[\"{RULE}\"]")),
        ] {
            assert_eq!(saved(one_rule.clone()), Ok(json!([RULE])), "{one_rule}");
        }
        assert_eq!(saved(json!([RULE, OTHER])), Ok(json!([RULE, OTHER])));

        let refused = |problem: &str| {
            Err(DbError::BadData(format!(
                "{problem} Leave the list empty to run the playbook on the cases of every rule."
            )))
        };
        for (sent, typed) in [
            (json!(["Brute force"]), "Brute force"),
            (json!([RULE, &OTHER[1..]]), &OTHER[1..]),
            (json!([7]), "7"),
            (json!("[\"x\"]"), "x"),
        ] {
            let problem = format!("\"{typed}\" is not the ID of a detection rule.");
            assert_eq!(saved(sent), refused(&problem));
        }
        for no_list in [json!(RULE), json!({ "_id": RULE }), json!(5), json!("{}")] {
            let problem = "Detection Rule IDs must be a list of the IDs of detection rules.";
            assert_eq!(saved(no_list), refused(problem));
        }
    }

    #[test]
    fn a_wrong_choice_is_told_every_choice_there_is() {
        let refusal = |choice: &str| {
            normalize_write(&mut row(json!({ choice: "Case opened" })))
                .map_err(|refusal| refusal.to_string())
        };
        assert_eq!(
            refusal("trigger"),
            Err("Trigger must be one of: Case Opened, Detection Added, Triaged as Likely Malicious, Manual.".to_string())
        );
        assert_eq!(
            refusal("detectionSource"),
            Err("Detection source must be one of: Detection Rule, Threat Intel, Connected Product, Manual, Entity Risk, Data Security.".to_string())
        );
    }
}
