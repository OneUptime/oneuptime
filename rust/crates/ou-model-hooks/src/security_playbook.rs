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
//! - A step naming a case priority or status names one of the project's: Set status never to the
//!   status every case starts in, a status that closes a case with a verdict, and none on one that
//!   does not.
//!
//! The steps are read as Node reads them for this rule (`parseSecurityPlaybookSteps`): a list, of
//! at most [`SECURITY_PLAYBOOK_MAX_STEPS`] steps, each of an action a playbook can run, with an id
//! of its own, and whether it waits for approval as its action says. What else Node's parser
//! cleans in a step's settings is not done here.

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

/// The most steps a playbook may have (`SECURITY_PLAYBOOK_MAX_STEPS`).
pub const SECURITY_PLAYBOOK_MAX_STEPS: usize = 25;

/// Who may let a containment step run without approval
/// (`TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS`).
pub const TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "SecurityAdmin"];

/// What a playbook's action is to the rule (`SecurityPlaybookActionDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybookAction {
    /// Its type, as a step names it.
    pub action: &'static str,
    /// What the step list calls it.
    pub title: &'static str,
    /// Whether it cuts somebody or something off, and so waits for approval.
    pub is_disruptive: bool,
    /// The connected product it acts through, for those that act on one.
    pub connection_provider: Option<&'static str>,
}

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

/// The verdicts a closed case takes (`SecurityCaseVerdict`).
const SECURITY_CASE_VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    "Undetermined",
];

/// `Step <n> (<title>)`, as a refusal names a step (`stepLabel`).
fn step_label(index: usize, action: &str) -> String {
    let title = playbook_action(action).map_or(action, |known| known.title);
    format!("Step {} ({title})", index + 1)
}

/// Whether `id` is an id as Node takes one (`ObjectID.isValidUUID`).
fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `readObject`: `value` when it is an object, else an empty one.
fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// A step's id, its action and settings, and what the rule reads of it.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    /// The step as written, with its id, its approval and its stamp as the rule leaves them.
    raw: Map<String, Value>,
    id: String,
    action: &'static PlaybookAction,
    config: Map<String, Value>,
    requires_approval: bool,
    approval_turned_off: Option<Map<String, Value>>,
}

/// `readApprovalTurnedOff`: who let a step run without approval, and when, as a step holds it.
fn read_approval_turned_off(value: Option<&Value>) -> Option<Map<String, Value>> {
    let record = read_object(value);
    let at = record
        .get("at")
        .and_then(Value::as_str)
        .filter(|at| !at.is_empty())?;
    let mut stamp = Map::new();
    if let Some(by) = record
        .get("byUserId")
        .and_then(Value::as_str)
        .filter(|by| is_valid_uuid(by))
    {
        stamp.insert("byUserId".to_string(), json!(by));
    }
    stamp.insert("at".to_string(), json!(at));
    Some(stamp)
}

/// `parseSecurityPlaybookSteps`, as far as this rule reads a step: a list of at most
/// [`SECURITY_PLAYBOOK_MAX_STEPS`] steps, each of an action a playbook can run, each with an id
/// of its own (a new one for a step with none, or one an earlier step has), waiting for approval
/// as its action says - a containment step unless it says not, any other only when it says so, a
/// step that stops the run never - and carrying who let it run without approval only when it is
/// a containment step that does.
fn parse_steps(value: Option<&Value>) -> Result<Vec<Step>, DbError> {
    let parsed;
    let raw = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                return Ok(Vec::new());
            }
            parsed = serde_json::from_str::<Value>(text)
                .map_err(|_| DbError::BadData("Playbook steps are not valid JSON.".to_string()))?;
            &parsed
        }
        Some(other) => other,
    };
    let items = match raw {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items,
        _ => {
            return Err(DbError::BadData(
                "Playbook steps must be a list.".to_string(),
            ))
        }
    };
    if items.len() > SECURITY_PLAYBOOK_MAX_STEPS {
        return Err(DbError::BadData(format!(
            "A playbook can have at most {SECURITY_PLAYBOOK_MAX_STEPS} steps."
        )));
    }
    let mut seen: Vec<String> = Vec::new();
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let mut step = read_object(Some(item));
            let named = step.get("action").and_then(Value::as_str);
            let Some(action) = named.and_then(playbook_action) else {
                let named = match step.get("action") {
                    Some(Value::String(text)) => text.clone(),
                    None | Some(Value::Null) => String::new(),
                    Some(other) => other.to_string(),
                };
                return Err(DbError::BadData(format!(
                    "Step {}: \"{named}\" is not an action a playbook can run.",
                    index + 1
                )));
            };
            let mut id = step
                .get("id")
                .and_then(Value::as_str)
                .map(|id| id.trim().to_string())
                .unwrap_or_default();
            if id.is_empty() || seen.contains(&id) {
                id = Uuid::new_v4().to_string();
            }
            seen.push(id.clone());
            let stops_the_run = action.action == "Stop Run";
            let requires_approval = if stops_the_run {
                false
            } else if action.is_disruptive {
                step.get("requiresApproval") != Some(&Value::Bool(false))
            } else {
                step.get("requiresApproval") == Some(&Value::Bool(true))
            };
            let approval_turned_off = (action.is_disruptive && !requires_approval)
                .then(|| read_approval_turned_off(step.get("approvalTurnedOff")))
                .flatten();
            let config = read_object(step.get("config"));
            step.insert("id".to_string(), json!(id));
            step.insert("config".to_string(), Value::Object(config.clone()));
            step.insert("requiresApproval".to_string(), json!(requires_approval));
            step.remove("approvalTurnedOff");
            if let Some(stamp) = &approval_turned_off {
                step.insert(
                    "approvalTurnedOff".to_string(),
                    Value::Object(stamp.clone()),
                );
            }
            Ok(Step {
                raw: step,
                id,
                action,
                config,
                requires_approval,
                approval_turned_off,
            })
        })
        .collect()
}

/// A row's stored steps; steps that no longer read count as none (`readStoredSteps`).
fn stored_steps(value: Option<&Value>) -> Vec<Step> {
    parse_steps(value).unwrap_or_default()
}

/// `mayTurnOffContainmentApproval`: OneUptime, a master admin, or a caller holding one of
/// [`TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS`] with no block on any.
fn may_turn_off_containment_approval(props: &InteractionProps) -> bool {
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
    steps: &[Step],
    stored: &[Step],
    props: &InteractionProps,
) -> Result<Vec<Value>, DbError> {
    let may_turn_off = may_turn_off_containment_approval(props);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let mut unstamped = step.raw.clone();
            unstamped.remove("approvalTurnedOff");
            if !step.action.is_disruptive || step.requires_approval {
                return Ok(Value::Object(unstamped));
            }
            let kept = stored.iter().find(|candidate| candidate.id == step.id).filter(|was| {
                was.approval_turned_off.is_some()
                    && !was.requires_approval
                    && was.action.action == step.action.action
                    && was.config == step.config
            });
            if let Some(stamp) = kept.and_then(|was| was.approval_turned_off.clone()) {
                unstamped.insert("approvalTurnedOff".to_string(), Value::Object(stamp));
                return Ok(Value::Object(unstamped));
            }
            if !may_turn_off {
                return Err(DbError::BadData(format!(
                    "Step {} ({}): a containment step waits for approval. Only a Security Admin can let it run without one.",
                    index + 1,
                    step.action.title
                )));
            }
            let mut stamp = Map::new();
            if let Some(user) = props.user_id.as_deref() {
                stamp.insert("byUserId".to_string(), json!(user));
            }
            stamp.insert("at".to_string(), json!(now));
            unstamped.insert("approvalTurnedOff".to_string(), Value::Object(stamp));
            Ok(Value::Object(unstamped))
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
    steps: &[Step],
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
                    step_label(index, step.action.action)
                )));
            }
        }
    }
    Ok(())
}

/// A setting of a step's, trimmed text (`readText`).
fn config_text(config: &Map<String, Value>, key: &str) -> String {
    config
        .get(key)
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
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
    steps: &mut [Step],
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
        let label = step_label(index, step.action.action);
        match step.action.action {
            "Set Case Priority" => {
                if row_with_id(&priorities, &config_text(&step.config, "priorityId")).is_none() {
                    return Err(DbError::BadData(format!(
                        "{label}: choose one of this project's case priorities."
                    )));
                }
            }
            "Set Case Status" => {
                let status_id = config_text(&step.config, "statusId");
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
                    step.raw
                        .insert("config".to_string(), Value::Object(step.config.clone()));
                } else if !SECURITY_CASE_VERDICTS
                    .contains(&config_text(&step.config, "verdict").as_str())
                {
                    return Err(DbError::BadData(format!(
                        "{label}: a case is closed with a verdict - choose one."
                    )));
                }
            }
            "Check Threat Intel" => {
                let raise_to = config_text(&step.config, "raisePriorityToId");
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

/// The project a row or a write is in.
fn project_of(data: &Map<String, Value>) -> Option<String> {
    data.get("projectId").and_then(ou_db_pg::relation_id::read)
}

/// The hooks of `SecurityPlaybook`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SecurityPlaybookHooks;

#[async_trait]
impl ModelHooks for SecurityPlaybookHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project) = project_of(&create_by.data) else {
            return Err(DbError::BadData("A playbook needs a project.".to_string()));
        };
        let mut steps = parse_steps(create_by.data.get("steps"))?;
        assert_connections_fit_steps(&ctx, &project, &steps).await?;
        let writes_steps = !matches!(create_by.data.get("steps"), None | Some(Value::Null));
        if writes_steps {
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
        let mut steps = parse_steps(update_by.data.get("steps"))?;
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
