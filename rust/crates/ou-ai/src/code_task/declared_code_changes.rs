//! A step of OneUptime AI's fix that its code would undo - a kubectl change a GitOps controller
//! puts back, or a change of a value of a cloud resource declared as code - asked for in that
//! code (Node's `DeclaredCodeChanges`, which `AutoRemediationAPI` serves):
//!
//! - `POST /auto-remediation/declared-code-owner` `{ suggestionId, sequence }`: the repositories
//!   connected to Code that may hold the step's code, ranked, each the reader may read, with
//!   whether they may ask AI to work in it - what the dialog that asks before opening the pull
//!   request shows.
//! - `POST /auto-remediation/declared-code-change` `{ suggestionId, sequence, codeRepositoryId }`:
//!   the pull request asked for - a Code task in that repository, asked as asking in Code is
//!   (its permission and its gate) and refused while the server has Code switched off. A step
//!   whose task is on its way gets that one back, and nothing is written. The incident's or
//!   alert's feed, and so its channels, say who asked, with a link to the task.
//! - `POST /auto-remediation/declared-code-changes` `{ suggestionId }`: each step's task as it
//!   stands - being written, opened (with its pull request), waiting for the person, ended
//!   without one, failed, or there in a task the reader may not read.
//!
//! Each reads the fix with the person's own permissions, in the project they asked in: a fix
//! they may not read is answered as one that does not exist. A fix for a private incident or
//! alert is asked for only through the record's owners, as approving it is, and its task gets
//! nothing of the record: its pull request is read by everyone with access to the repository. A
//! fix that was rolled back has no change to keep.
//!
//! A step that sets a value of a cloud resource its code declares - a scale, a concurrency, a roll
//! back to a version - is asked for in that code too (Terraform, CloudFormation, Bicep, Pulumi),
//! found by the resource's tags and the repositories' files.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use ou_code_host::declared_code::{
    best, read_declared_code, repository_full_name, DeclaredCode, DeclaredCodeOwnerCandidate,
    DeclaredCodeOwnerReason, DeclaredResource,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::js;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_resource_policy::cloud_catalog::{get_cloud_operation, read_cloud_replaced_value};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::access::{select_of, table, Repository};
use super::context::{ContextBuilder, ContextInput};
use super::declared_code_owner::{find_candidates, find_git_ops_candidates, git_ops_declared_code};
use super::present::state_of;
use super::reads::CODE_FIX;
use super::writes::{assert_can_start, read_message, start_task, StartedTask, TurnLinks};
use super::{
    answer, body_of, caller, is_uuid, next_err, CodeTaskApiState, AUTHENTICATION_REQUIRED_MESSAGE,
};
use crate::auto_remediation::command_plan::{
    CommandPlan, CommandRunStatus, CommandStepType, PlanCommand,
};
use crate::auto_remediation::declared_code_change::{
    declared_code_change_request, declared_code_target, git_ops_declared_code_change_request,
    is_step_number, lasting_cloud_change, lasting_git_ops_change,
    read_declared_code_change_task_context, DeclaredCodeChangeTaskContext, DeclaredCodeTarget,
    DeclaredResourceFacts, LastingCloudChange, LastingGitOpsChange, RequestReason,
};
use crate::auto_remediation::feed::INDIGO_500;
use crate::auto_remediation::git_ops::{CommandGitOps, LastingFixReason, RevertWatch};
use crate::unified_approval::{
    private_record_refusal, reaches_private_record, ApprovalContext, ApprovalError,
};

/// A step whose resource no code declares (`DECLARED_CODE_NOT_DECLARED_MESSAGE`).
pub const DECLARED_CODE_NOT_DECLARED_MESSAGE: &str =
    "This step's resource is not declared as code, so there is no code to change.";

/// A step whose change the code does not declare (`DECLARED_CODE_NOT_LASTING_MESSAGE`).
pub const DECLARED_CODE_NOT_LASTING_MESSAGE: &str = "This step's change sets nothing the code declares - a restart, a reboot, a start or a fail over is not undone by the next apply - so there is no code to change.";

/// A step the fix does not have (`DECLARED_CODE_STEP_NOT_FOUND_MESSAGE`).
pub const DECLARED_CODE_STEP_NOT_FOUND_MESSAGE: &str = "This fix has no such step.";

/// A fix that was rolled back (`DECLARED_CODE_ROLLED_BACK_MESSAGE`).
pub const DECLARED_CODE_ROLLED_BACK_MESSAGE: &str = "This fix did not work and was rolled back, so no pull request is opened to keep its change. If you still want the change, ask for it in Code.";

/// A step that is not one of the fix's (`readSequence`).
pub const DECLARED_CODE_SEQUENCE_MESSAGE: &str = "sequence must be a step of the fix.";

/// A pull request asked for in no repository (`DeclaredCodeChanges.start`).
pub const DECLARED_CODE_REPOSITORY_REQUIRED_MESSAGE: &str =
    "Choose the repository the pull request goes to.";

/// What a refused pull request of a private record's fix says it was
/// (`OPEN_FIX_PULL_REQUEST_ACTION`).
pub const OPEN_FIX_PULL_REQUEST_ACTION: &str = "open a pull request for this fix";

/// A fix that is not there, or one the person may not read (`findReadableSuggestionId`).
const FIX_NOT_FOUND_MESSAGE: &str =
    "Auto-remediation suggestion not found (or you do not have access to it).";

/// A request that names no fix (`findReadableSuggestionId`).
const FIX_REQUIRED_MESSAGE: &str = "suggestionId is required.";

/// `CommonAPI.assertAuthenticatedUser`'s refusal of a caller who is not a person.
const USER_SESSION_REQUIRED_MESSAGE: &str = "A logged-in user session is required.";

/// `CommonAPI.assertTenantScoped`'s refusal of a request with no project.
const TENANT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// The most Code tasks of one fix read at once (`MAX_TASKS_PER_FIX`).
const MAX_TASKS_PER_FIX: i64 = 50;

/// What a GitOps step's task keeps as the kind of what it changes.
const KUBERNETES_CLUSTER: &str = "KubernetesCluster";

/// The table fixes are kept in.
const FIX_TABLE: &str = "AutoRemediationSuggestion";

/// `POST /auto-remediation/declared-code-owner` (`DeclaredCodeChanges.getOwner`).
pub(crate) async fn owner(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match person(&state, headers, &raw, false).await {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    answer(get_owner(&state, &props, project_id, &body).await, &props)
}

/// `POST /auto-remediation/declared-code-change` (`DeclaredCodeChanges.start`).
pub(crate) async fn start(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match person(&state, headers, &raw, true).await {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    answer(
        ask_for_change(&state, &props, project_id, &body).await,
        &props,
    )
}

/// `POST /auto-remediation/declared-code-changes` (`DeclaredCodeChanges.list`).
pub(crate) async fn list(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match person(&state, headers, &raw, false).await {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    answer(
        list_changes(&state, &props, project_id, &body).await,
        &props,
    )
}

/// The caller, a person, the project they asked in, and the request's body (`UserMiddleware`,
/// `getLoggedInProps`, `CommonAPI.assertTenantScoped`) - with `needs_code`, refused first while
/// the server has Code switched off (`ServerProductRoutes.refuseWhileOff(ProductKey.Code)`) - or
/// the answer to a refusal.
async fn person(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    raw: &Bytes,
    needs_code: bool,
) -> Result<(InteractionProps, Uuid, Map<String, Value>), Response> {
    let body = body_of(raw);
    let props = caller(state, headers, HashMap::new(), &body).await?;
    if needs_code {
        if let Err(error) = state
            .server_products
            .assert_product_is_on(ProductKey::Code)
            .await
        {
            return Err(next_err(&error, &props));
        }
    }
    match signed_in_project(&props) {
        Ok(project_id) => Ok((props, project_id, body)),
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// `getLoggedInProps` and `CommonAPI.assertTenantScoped`: credentials, a person's, and the
/// project the request names.
fn signed_in_project(props: &InteractionProps) -> Result<Uuid, DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if props.user_id.as_deref().is_none_or(str::is_empty) {
        return Err(DbError::NotAuthorized(
            USER_SESSION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData(TENANT_REQUIRED_MESSAGE.to_string()))
}

/// `readSequence`: a step, as a number or as text that is one - a whole number from 1.
fn read_sequence(raw: Option<&Value>) -> Result<i64, DbError> {
    let sequence = match raw {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !js::trim(text).is_empty() => {
            Some(js::string_to_number(js::trim(text)))
        }
        _ => None,
    };
    sequence
        .filter(|sequence| is_step_number(*sequence))
        // A whole number JavaScript holds exactly, so an i64 holds it too.
        .map(|sequence| sequence as i64)
        .ok_or_else(|| DbError::BadData(DECLARED_CODE_SEQUENCE_MESSAGE.to_string()))
}

/// Whether `error` says the person may not read the row, rather than that nobody could tell.
fn is_a_no(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::NotFound(_)
            | DbError::Forbidden(_)
            | DbError::SsoRequired(_)
    )
}

/// `findReadableSuggestionId`: the fix `raw` names, read with the person's own permissions -
/// one they may not read is answered exactly as one that does not exist.
async fn readable_fix_id(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    raw: Option<&Value>,
) -> Result<Uuid, DbError> {
    let fix_id = raw
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::BadData(FIX_REQUIRED_MESSAGE.to_string()))?;
    let found = state
        .db
        .find_one_by_id(table(FIX_TABLE)?, fix_id, Some(&select_of(&["_id"])), props)
        .await;
    match found {
        Ok(Some(_)) => Ok(fix_id),
        Ok(None) => Err(DbError::BadData(FIX_NOT_FOUND_MESSAGE.to_string())),
        Err(error) if is_a_no(&error) => Err(DbError::BadData(FIX_NOT_FOUND_MESSAGE.to_string())),
        Err(error) => Err(error),
    }
}

/// The fix a step is of, as OneUptime read it.
#[derive(Debug, Clone, Copy)]
struct Fix {
    id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
}

impl Fix {
    /// The incident it is for, else its alert (`RemediationFixProducts.ofSubject` names each).
    fn subject(&self) -> Option<Subject> {
        self.incident_id
            .map(Subject::Incident)
            .or_else(|| self.alert_id.map(Subject::Alert))
    }

    /// The products of the records it is for (`RemediationFixProducts.ofSubject`).
    fn products(&self) -> Vec<ProductKey> {
        let mut products = Vec::new();
        if self.incident_id.is_some() {
            products.push(ProductKey::Incidents);
        }
        if self.alert_id.is_some() {
            products.push(ProductKey::Alerts);
        }
        products
    }
}

/// The record a fix is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    Incident(Uuid),
    Alert(Uuid),
}

impl Subject {
    /// Its table.
    const fn table(self) -> &'static str {
        match self {
            Self::Incident(_) => "Incident",
            Self::Alert(_) => "Alert",
        }
    }

    /// Its id.
    const fn id(self) -> Uuid {
        match self {
            Self::Incident(id) | Self::Alert(id) => id,
        }
    }

    /// What a private one is called (`DeclaredCodePrivateRecord`).
    const fn word(self) -> &'static str {
        match self {
            Self::Incident(_) => "incident",
            Self::Alert(_) => "alert",
        }
    }
}

/// What a step changes that its code declares (`DeclaredStep`'s two kinds).
#[derive(Debug, Clone)]
enum StepChange {
    /// A kubectl step a GitOps controller would put back.
    GitOps(LastingGitOpsChange),
    /// A step that sets a value of a cloud resource declared as code, and the resource as the
    /// account's inventory has it.
    Cloud {
        change: LastingCloudChange,
        resource: DeclaredResourceFacts,
    },
}

/// The step a person asked about (`DeclaredStep`), with the fix's plan it is a step of.
#[derive(Debug, Clone)]
struct DeclaredStep {
    fix: Fix,
    plan: CommandPlan,
    command: PlanCommand,
    change: StepChange,
    declared: DeclaredCode,
    /// What declares it, as the dialog names it: who declares a workload, or what the
    /// resource's tags say manages it.
    managed_as_code: String,
}

impl DeclaredStep {
    /// The change, in words.
    fn sentence(&self) -> &str {
        match &self.change {
            StepChange::GitOps(change) => &change.sentence,
            StepChange::Cloud { change, .. } => &change.sentence,
        }
    }

    /// Where the change goes in its code, when that is known.
    fn target(&self) -> Option<DeclaredCodeTarget> {
        match &self.change {
            StepChange::GitOps(change) => change.target.clone(),
            StepChange::Cloud { change, .. } => declared_code_target(change, self.declared.kind),
        }
    }

    /// Whether it is a GitOps step: a fix has one pull request for those.
    const fn is_git_ops(&self) -> bool {
        matches!(self.change, StepChange::GitOps(_))
    }
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "Reading a fix's declared code change failed: {error}"
    ))
}

/// `readStep`: the step a person asked about, in a fix they may read, in the project they asked
/// in - one whose change lasts only once the code that declares it says the same.
async fn read_step(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<DeclaredStep, DbError> {
    let sequence = read_sequence(body.get("sequence"))?;
    let fix_id = readable_fix_id(state, props, body.get("suggestionId")).await?;
    let row = sqlx::query(
        r#"SELECT "_id", "incidentId", "alertId", "commandPlan" FROM "AutoRemediationSuggestion"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(fix_id)
    .bind(project_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| DbError::BadData(FIX_NOT_FOUND_MESSAGE.to_string()))?;
    let fix = Fix {
        id: row.try_get("_id").map_err(failed)?,
        incident_id: row.try_get("incidentId").map_err(failed)?,
        alert_id: row.try_get("alertId").map_err(failed)?,
    };
    let stored: Option<Value> = row.try_get("commandPlan").map_err(failed)?;
    let plan = CommandPlan::parse(stored.as_ref());
    let command = plan.as_ref().and_then(|plan| {
        plan.commands
            .iter()
            .find(|command| command.sequence == sequence)
            .cloned()
    });
    let (Some(plan), Some(command)) = (plan, command) else {
        return Err(DbError::BadData(
            DECLARED_CODE_STEP_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    if command.step_type == CommandStepType::Kubectl {
        let is_put_back = command
            .revert_watch
            .as_ref()
            .is_some_and(|watch| watch.put_back_at.is_some());
        let puts_back = command
            .git_ops
            .as_ref()
            .is_some_and(|owner| owner.puts_back);
        if !puts_back && !is_put_back {
            // Who declares it leaves this change alone; nobody does.
            let refusal = if command.git_ops.is_some() {
                DECLARED_CODE_NOT_LASTING_MESSAGE
            } else {
                DECLARED_CODE_NOT_DECLARED_MESSAGE
            };
            return Err(DbError::BadData(refusal.to_string()));
        }
        let change = lasting_git_ops_change(
            &command.command,
            command.git_ops.as_ref(),
            command.revert_watch.as_ref(),
        )
        .ok_or_else(|| DbError::BadData(DECLARED_CODE_NOT_LASTING_MESSAGE.to_string()))?;
        let declared = git_ops_declared_code(command.git_ops.as_ref());
        let managed_as_code = command
            .git_ops
            .as_ref()
            .map_or_else(|| "GitOps".to_string(), CommandGitOps::describe);
        return Ok(DeclaredStep {
            fix,
            plan,
            command,
            change: StepChange::GitOps(change),
            declared,
            managed_as_code,
        });
    }
    let declared = read_declared_code(command.managed_as_code.as_deref());
    let resource_type = command
        .resource_type
        .filter(|kind| command.step_type == CommandStepType::ResourceCommand && kind.is_cloud());
    let account_id = command
        .resource_id
        .as_deref()
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok());
    let (Some(declared), Some(resource_type), Some(account_id)) =
        (declared, resource_type, account_id)
    else {
        return Err(DbError::BadData(
            DECLARED_CODE_NOT_DECLARED_MESSAGE.to_string(),
        ));
    };
    let change = lasting_cloud_change(resource_type.as_str(), &command.command)
        .ok_or_else(|| DbError::BadData(DECLARED_CODE_NOT_LASTING_MESSAGE.to_string()))?;
    // The resource as the account's inventory has it: its name and tags.
    let target = find_change_target(state, project_id, account_id, &change).await?;
    let resource = DeclaredResourceFacts {
        provider_resource_id: target
            .as_ref()
            .map(|target| target.provider_resource_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| change.resource_id.clone()),
        name: target
            .as_ref()
            .map(|target| target.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| change.resource_name.clone()),
        tags: target.map(|target| target.tags).unwrap_or_default(),
    };
    let managed_as_code = command
        .managed_as_code
        .clone()
        .filter(|managed| !managed.is_empty())
        .unwrap_or_else(|| declared.name.clone());
    Ok(DeclaredStep {
        fix,
        plan,
        command,
        change: StepChange::Cloud { change, resource },
        declared,
        managed_as_code,
    })
}

/// A cloud resource as the account's inventory lists it (`CloudChangeTarget`).
#[derive(Debug, Clone)]
struct ChangeTarget {
    provider_resource_id: String,
    name: String,
    /// Its tags whose values are text.
    tags: Vec<(String, String)>,
}

/// `CloudAiTargets.findChangeTarget`: the inventory row a change names in the account the step's
/// agent serves - live and not archived - or none when the inventory does not list it. Azure ids
/// are compared without case, the others exactly.
async fn find_change_target(
    state: &CodeTaskApiState,
    project_id: Uuid,
    cloud_account_id: Uuid,
    change: &LastingCloudChange,
) -> Result<Option<ChangeTarget>, DbError> {
    if change.resource_id.is_empty() {
        return Ok(None);
    }
    let provider = change.provider.key();
    let account: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "accountId" FROM "CloudAccount"
           WHERE "_id" = $1 AND "projectId" = $2 AND "provider" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .bind(provider)
    .fetch_optional(&state.pool)
    .await
    .map_err(failed)?;
    let Some(account) = account.flatten().filter(|account| !account.is_empty()) else {
        return Ok(None);
    };
    let same_id = if provider == "azure" {
        r#"lower(r."providerResourceId") = lower($4)"#
    } else {
        r#"r."providerResourceId" = $4"#
    };
    // Its tags whose values are text, in the order the inventory keeps them (`Object.keys`).
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."name", r."providerResourceId",
                  (SELECT jsonb_agg(jsonb_build_array(t.key, t.value))
                     FROM jsonb_each(CASE WHEN jsonb_typeof(r."cloudTags") = 'object'
                                          THEN r."cloudTags" ELSE '{{}}'::jsonb END) AS t
                    WHERE jsonb_typeof(t.value) = 'string') AS "tagPairs"
           FROM "CloudResource" r
           WHERE r."projectId" = $1 AND r."cloudProvider" = $2
             AND lower(r."cloudAccountId") = lower($3) AND {same_id}
             AND r."isArchived" = FALSE AND r."deletedAt" IS NULL
           LIMIT 1"#
    )))
    .bind(project_id)
    .bind(provider)
    .bind(&account)
    .bind(&change.resource_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let tags: Option<Value> = row.try_get("tagPairs").map_err(failed)?;
    Ok(Some(ChangeTarget {
        provider_resource_id: row
            .try_get::<Option<String>, _>("providerResourceId")
            .map_err(failed)?
            .unwrap_or_default(),
        name: row
            .try_get::<Option<String>, _>("name")
            .map_err(failed)?
            .unwrap_or_default(),
        tags: match tags {
            Some(Value::Array(pairs)) => pairs
                .iter()
                .filter_map(|pair| {
                    let key = pair.get(0)?.as_str()?;
                    let value = pair.get(1)?.as_str()?;
                    Some((key.to_string(), value.to_string()))
                })
                .collect(),
            _ => Vec::new(),
        },
    }))
}

/// `getPrivateRecord`: the kind of private record the fix is for, when it is for one - its
/// incident or alert as it is now, read as OneUptime (the person read the fix, and so the record,
/// beforehand).
async fn private_record_of(
    state: &CodeTaskApiState,
    fix: &Fix,
) -> Result<Option<&'static str>, DbError> {
    let Some(subject) = fix.subject() else {
        return Ok(None);
    };
    let statement = match subject {
        Subject::Incident(_) => {
            r#"SELECT "isPrivate" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        }
        Subject::Alert(_) => {
            r#"SELECT "isPrivate" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        }
    };
    let is_private: Option<Option<bool>> = sqlx::query_scalar(statement)
        .bind(subject.id())
        .fetch_optional(&state.pool)
        .await
        .map_err(failed)?;
    Ok((is_private.flatten() == Some(true)).then_some(subject.word()))
}

/// What the dialog that asks before opening the pull request shows (`getOwner`).
async fn get_owner(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let step = read_step(state, props, project_id, body).await?;
    let ranked = match &step.change {
        StepChange::GitOps(_) => {
            find_git_ops_candidates(
                state,
                project_id,
                step.command.git_ops.as_ref(),
                step.command.revert_watch.as_ref(),
                None,
            )
            .await?
        }
        StepChange::Cloud { resource, .. } => {
            let tags: Map<String, Value> = resource
                .tags
                .iter()
                .map(|(key, value)| (key.clone(), json!(value)))
                .collect();
            find_candidates(
                state,
                project_id,
                &step.declared,
                DeclaredResource {
                    name: &resource.name,
                    tags: &tags,
                    additional_names: &[],
                },
            )
            .await?
        }
    };
    let id_of = |candidate: &DeclaredCodeOwnerCandidate| Uuid::parse_str(&candidate.repository.id);
    // Only the repositories the reader may read are named to them, read by their ids.
    let ranked_ids: Vec<Uuid> = ranked
        .iter()
        .filter_map(|candidate| id_of(candidate).ok())
        .collect();
    let access = state.access(props, project_id);
    let readable: HashSet<Uuid> = access
        .readable_repositories_by_ids(&ranked_ids)
        .await?
        .into_iter()
        .map(|repository| repository.id)
        .collect();
    let readable_ranked: Vec<DeclaredCodeOwnerCandidate> = ranked
        .into_iter()
        .filter(|candidate| id_of(candidate).is_ok_and(|id| readable.contains(&id)))
        .collect();
    // Offered with why: the ones something points to. Any other is found by the dialog's search.
    let candidates: Vec<DeclaredCodeOwnerCandidate> = readable_ranked
        .iter()
        .filter(|candidate| candidate.reason != DeclaredCodeOwnerReason::NoEvidence)
        .cloned()
        .collect();
    let best_id = best(&candidates).map(|candidate| candidate.repository.id.clone());
    let candidate_ids: Vec<Uuid> = candidates
        .iter()
        .filter_map(|candidate| id_of(candidate).ok())
        .collect();
    let askable = access.askable_repository_ids(&candidate_ids).await?;
    let private_record = private_record_of(state, &step.fix).await?;
    let listed: Vec<Value> = candidates
        .iter()
        .map(|candidate| {
            json!({
                "repositoryId": candidate.repository.id,
                "name": candidate.repository.name,
                "fullName": candidate.repository.full_name(),
                "reason": candidate.reason.as_str(),
                "matchedPaths": candidate.matched_paths,
                "isBest": best_id.as_deref() == Some(candidate.repository.id.as_str()),
                "canAsk": id_of(candidate).is_ok_and(|id| askable.contains(&id)),
            })
        })
        .collect();
    let mut owner = Map::new();
    // The pull request leaves a private record out, and the dialog says so.
    if let Some(private_record) = private_record {
        owner.insert("privateRecord".to_string(), json!(private_record));
    }
    owner.insert("sequence".to_string(), json!(step.command.sequence));
    owner.insert("managedAsCode".to_string(), json!(step.managed_as_code));
    owner.insert("codeKind".to_string(), json!(step.declared.kind.as_str()));
    owner.insert("sentence".to_string(), json!(step.sentence()));
    owner.insert("target".to_string(), json!(step.target()));
    owner.insert("candidates".to_string(), Value::Array(listed));
    // Any connected repository the reader reads, to search for.
    owner.insert(
        "hasRepository".to_string(),
        json!(!readable_ranked.is_empty()),
    );
    Ok(Value::Object(owner))
}

/// One of a fix's Code tasks: its first turn (`findTasks`' select).
#[derive(Debug, Clone)]
struct FixTask {
    id: Uuid,
    status: Option<String>,
    needs_user_input: Option<bool>,
    task_context: Option<Value>,
    code_repository_id: Option<Uuid>,
}

impl FixTask {
    /// The step it was asked for (`readDeclaredCodeChangeTaskContext`).
    fn declared_code_change(&self) -> Option<DeclaredCodeChangeTaskContext> {
        read_declared_code_change_task_context(
            self.task_context
                .as_ref()
                .and_then(|context| context.get("declaredCodeChange")),
        )
    }
}

/// `findTasks`: the fix's Code tasks, the newest first - their first turns - read as OneUptime.
async fn find_tasks(
    state: &CodeTaskApiState,
    project_id: Uuid,
    fix_id: Uuid,
) -> Result<Vec<FixTask>, DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT \"_id\", \"status\", \"needsUserInput\", \"taskContext\", \"codeRepositoryId\" \
         FROM \"AIRun\" WHERE \"projectId\" = $1 AND \"runType\" = '{CODE_FIX}' AND \
         \"triggeredByAutoRemediationSuggestionId\" = $2 AND \"codeTaskId\" IS NULL AND \
         \"deletedAt\" IS NULL ORDER BY \"createdAt\" DESC, \"_id\" ASC LIMIT {MAX_TASKS_PER_FIX}"
    )))
    .bind(project_id)
    .bind(fix_id)
    .fetch_all(&state.pool)
    .await
    .map_err(failed)?;
    rows.iter()
        .map(|row| {
            Ok(FixTask {
                id: row.try_get("_id")?,
                status: row.try_get("status")?,
                needs_user_input: row.try_get("needsUserInput")?,
                task_context: row.try_get("taskContext")?,
                code_repository_id: row.try_get("codeRepositoryId")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)
}

/// `assertReachesFixSubject`: a fix for a private incident or alert is acted on only through the
/// record's owners - opening its pull request takes what approving it takes, through a team that
/// owns the record.
async fn assert_reaches_fix_subject(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    user_id: &str,
    fix: &Fix,
) -> Result<(), DbError> {
    let Some(subject) = fix.subject() else {
        return Ok(());
    };
    let context = ApprovalContext::new(&project_id.to_string(), user_id, props, Utc::now());
    let is_reached = reaches_private_record(
        &state.db,
        &context,
        subject.table(),
        subject.id(),
        &[DatabaseRequestType::Create],
    )
    .await
    .map_err(|error| match error {
        ApprovalError::NotAuthorized(message) => DbError::NotAuthorized(message),
        ApprovalError::Ai(error) => DbError::Database(error.to_string()),
    })?;
    if is_reached {
        return Ok(());
    }
    Err(DbError::NotAuthorized(private_record_refusal(
        OPEN_FIX_PULL_REQUEST_ACTION,
        subject.table(),
    )))
}

/// `start`: the pull request asked for - a Code task in the repository the person confirmed, or
/// the step's task already on its way.
async fn ask_for_change(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let repository_id = body
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::BadData(DECLARED_CODE_REPOSITORY_REQUIRED_MESSAGE.to_string()))?;
    let step = read_step(state, props, project_id, body).await?;
    // A fix that did not work and was rolled back has no change to keep.
    if step.plan.is_fix_rolled_back() {
        return Err(DbError::BadData(
            DECLARED_CODE_ROLLED_BACK_MESSAGE.to_string(),
        ));
    }
    let user_id = props.user_id.clone().unwrap_or_default();
    assert_reaches_fix_subject(state, props, project_id, &user_id, &step.fix).await?;
    // Its record's feed and channels get the pull request: not while its product is off.
    for product in step.fix.products() {
        state.server_products.assert_product_is_on(product).await?;
    }
    // A step whose task is on its way, or done, gets that one back. A GitOps step's fix has one
    // pull request.
    let tasks = find_tasks(state, project_id, step.fix.id).await?;
    let current = tasks.iter().find(|task| {
        let Some(context) = task.declared_code_change() else {
            return false;
        };
        if matches!(
            task.status.as_deref(),
            Some("Error" | "Stale" | "Cancelled")
        ) {
            return false;
        }
        context.sequence == step.command.sequence
            || (step.is_git_ops() && context.resource_type == KUBERNETES_CLUSTER)
    });
    if let Some(current) = current {
        return Ok(json!({ "taskId": current.id.to_string(), "wasAlreadyAsked": true }));
    }
    // As asking in Code: the person's permission, then everything AI needs.
    let repository = state
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    assert_can_start(state, props, project_id, &repository).await?;
    let private_record = private_record_of(state, &step.fix).await?;
    let has_live_change_run = step
        .command
        .execution
        .as_ref()
        .is_some_and(|run| run.status == CommandRunStatus::Succeeded);
    let message = match &step.change {
        StepChange::GitOps(change) => git_ops_declared_code_change_request(
            change,
            step.command.git_ops.as_ref(),
            step.command.revert_watch.as_ref(),
            if step
                .command
                .revert_watch
                .as_ref()
                .is_some_and(|watch| watch.put_back_at.is_some())
            {
                RequestReason::Triggered(LastingFixReason::ControllerPutBack)
            } else {
                RequestReason::Manual
            },
            has_live_change_run,
            step.command
                .git_ops_lasting_fix
                .as_ref()
                .map_or(&[][..], |fix| fix.matched_paths.as_slice()),
            private_record.is_some(),
        ),
        StepChange::Cloud { change, resource } => declared_code_change_request(
            change,
            &step.declared,
            resource,
            &step.command.command,
            replaced_value(&step.command, change).as_deref(),
            has_live_change_run,
        ),
    };
    // The incident or alert, as the person may read it, is the task's context - unless it is
    // private: its pull request is read by everyone with access to the repository.
    let inputs: Vec<ContextInput> = match (private_record, step.fix.subject()) {
        (None, Some(subject)) => vec![ContextInput::Record {
            kind: subject.table(),
            id: subject.id(),
        }],
        _ => Vec::new(),
    };
    let context = if inputs.is_empty() {
        Vec::new()
    } else {
        let built = ContextBuilder {
            db: &state.db,
            props,
            project_id,
            telemetry: state.telemetry.as_deref(),
            source_maps: Some(&state.pool),
        }
        .build(&inputs)
        .await;
        // The request says what to change; the record only adds why.
        built.unwrap_or_else(|error| {
            tracing::debug!(
                error = %error,
                "the fix's record could not be added to its declared code change's task"
            );
            Vec::new()
        })
    };
    let message = read_message(Some(&Value::String(message)))?;
    let declared_code_change = DeclaredCodeChangeTaskContext {
        suggestion_id: step.fix.id,
        sequence: step.command.sequence,
        resource_type: if step.is_git_ops() {
            KUBERNETES_CLUSTER.to_string()
        } else {
            step.command
                .resource_type
                .map(|kind| kind.as_str().to_string())
                .unwrap_or_default()
        },
        resource_id: if step.is_git_ops() {
            step.command
                .kubernetes_cluster_id
                .clone()
                .unwrap_or_default()
        } else {
            step.command.resource_id.clone().unwrap_or_default()
        },
        command: step.command.command.clone(),
        managed_as_code: step.managed_as_code.clone(),
    };
    let task_id = start_task(
        state,
        project_id,
        StartedTask {
            user_id: Uuid::parse_str(user_id.trim()).ok(),
            repository_id: repository.id,
            message: &message,
            context,
            ai_insight_id: None,
            holds_to: &[],
            base_branch: None,
            links: TurnLinks {
                auto_remediation_suggestion_id: Some(step.fix.id),
                task_context: Map::from_iter([(
                    "declaredCodeChange".to_string(),
                    declared_code_change.to_json(),
                )]),
                ..TurnLinks::default()
            },
        },
    )
    .await?;
    say_it_was_asked(
        state,
        props,
        project_id,
        &user_id,
        &step,
        &repository,
        task_id,
    )
    .await;
    Ok(json!({ "taskId": task_id.to_string(), "wasAlreadyAsked": false }))
}

/// `readReplacedValue`: the value the live change replaced, when it ran and its output said.
fn replaced_value(command: &PlanCommand, change: &LastingCloudChange) -> Option<String> {
    let run = command
        .execution
        .as_ref()
        .filter(|run| run.status == CommandRunStatus::Succeeded)?;
    let key = get_cloud_operation(&change.operation)?.undo?.value_key?;
    read_cloud_replaced_value(run.output.as_deref().unwrap_or_default()).remove(key)
}

/// The Dashboard's page of a Code task (`getCodeTaskPageUrl`), at the Dashboard the server is
/// told of - without a trailing `/` - or Node's own when it is told none
/// (`http://localhost/dashboard`).
fn task_page_url(state: &CodeTaskApiState, project_id: Uuid, task_id: Uuid) -> String {
    let nodes_own = DashboardUrl::default();
    let dashboard = match state.dashboard_url() {
        Some(dashboard) => dashboard.trim_end_matches('/'),
        None => nodes_own.as_str(),
    };
    format!("{dashboard}/{project_id}/code/tasks/{task_id}")
}

/// Says on the fix's incident's or alert's feed, and so in its channels, who asked for the pull
/// request (`postFeedNote` with `leadWithAuthor`): "Maya Chen asked OneUptime AI for a pull
/// request to the Argo CD code in acme/deploy: Scale deployment/web in namespace shop to 4
/// replicas." The change names its workload, so the note does not name it twice. A note that
/// cannot be written is logged.
async fn say_it_was_asked(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    user_id: &str,
    step: &DeclaredStep,
    repository: &Repository,
    task_id: Uuid,
) {
    let Some(subject) = step.fix.subject() else {
        return;
    };
    let (event_type, record) = match subject {
        Subject::Incident(id) => (
            IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
            WorkspaceRecord::new(
                project_id.to_string(),
                WorkspaceEventType::Incident,
                id.to_string(),
            ),
        ),
        Subject::Alert(id) => (
            AlertFeedEventType::AUTO_REMEDIATION.as_str(),
            WorkspaceRecord::new(
                project_id.to_string(),
                WorkspaceEventType::Alert,
                id.to_string(),
            ),
        ),
    };
    let product = state.product_name().await;
    let full_name = repository_full_name(
        repository.name.as_deref().unwrap_or_default(),
        repository.organization_name.as_deref().unwrap_or_default(),
        repository.repository_name.as_deref().unwrap_or_default(),
    );
    let page = task_page_url(state, project_id, task_id);
    let markdown = FeedMarkdown::template(
        &[
            "asked ",
            " AI for a pull request to the ",
            " code in ",
            ": ",
            ". [View the task](",
            ")",
        ],
        &[
            MarkdownArg::Text(&product),
            MarkdownArg::Text(&step.declared.name),
            MarkdownArg::Text(&full_name),
            MarkdownArg::Text(step.sentence()),
            MarkdownArg::Text(&page),
        ],
    );
    let entry = RecordEntry::new(event_type, markdown.into_string())
        .color(INDIGO_500)
        .made_by(Some(user_id), props)
        .posted_with_author();
    let feeds = RecordFeeds::new(DashboardUrl::default(), Arc::clone(&state.messaging));
    if !feeds.write(&state.db, &record, entry).await {
        tracing::error!(
            task_id = %task_id,
            "could not post to the fix's feed that its declared code change was asked for"
        );
    }
}

/// `list`: each step's task as it stands, for whoever may read the fix.
async fn list_changes(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let fix_id = readable_fix_id(state, props, body.get("suggestionId")).await?;
    let tasks = find_tasks(state, project_id, fix_id).await?;
    // The newest task of each step: an older one failed, and was asked again.
    let mut latest: Vec<(i64, FixTask)> = Vec::new();
    for task in tasks {
        if let Some(context) = task.declared_code_change() {
            if !latest
                .iter()
                .any(|(sequence, _)| *sequence == context.sequence)
            {
                latest.push((context.sequence, task));
            }
        }
    }
    if latest.is_empty() {
        return Ok(json!({ "changes": [] }));
    }
    // A step's task is read as its own page reads it, for this reader: one they may not read is
    // there, and nothing of it is read or sent (`CodeTaskThread.findTasksHiddenFrom`).
    let runs = state.runs(project_id);
    let task_ids: Vec<Uuid> = latest.iter().map(|(_, task)| task.id).collect();
    let readable_tasks = runs.readable_ids(&task_ids, props).await?;
    let shown: Vec<&FixTask> = latest
        .iter()
        .map(|(_, task)| task)
        .filter(|task| readable_tasks.contains(&task.id))
        .collect();
    let shown_ids: Vec<Uuid> = shown.iter().map(|task| task.id).collect();
    let replies = runs.replies_read(&shown_ids).await?;
    let pull_requests = runs.shown_pull_requests(&shown_ids).await?;
    let repository_ids: Vec<Uuid> = shown
        .iter()
        .filter_map(|task| task.code_repository_id)
        .collect();
    let readable_names: HashMap<Uuid, String> = state
        .access(props, project_id)
        .readable_repositories_by_ids(&repository_ids)
        .await?
        .into_iter()
        .map(|repository| {
            let name = repository_full_name(
                repository.name.as_deref().unwrap_or_default(),
                repository.organization_name.as_deref().unwrap_or_default(),
                repository.repository_name.as_deref().unwrap_or_default(),
            );
            (repository.id, name)
        })
        .collect();
    let mut changes: Vec<(i64, Value)> = Vec::with_capacity(latest.len());
    for (sequence, task) in &latest {
        if !readable_tasks.contains(&task.id) {
            changes.push((
                *sequence,
                json!({ "sequence": sequence, "taskId": "", "repositoryName": "", "state": "hidden" }),
            ));
            continue;
        }
        // Its newest turn says how it stands, and the pull request any turn opened.
        let newest = replies
            .get(&task.id)
            .and_then(|replies| replies.newest.as_ref());
        let task_state = match newest {
            Some(turn) => state_of(turn.status.as_deref(), turn.needs_user_input),
            None => state_of(task.status.as_deref(), task.needs_user_input),
        };
        let pull_request = pull_requests.get(&task.id);
        let repository_name = task
            .code_repository_id
            .and_then(|id| readable_names.get(&id))
            .filter(|name| !name.is_empty());
        let change_state = match (pull_request, task_state) {
            (Some(_), _) => "opened",
            (None, "Working") => "writing",
            // Nothing moves until the person answers.
            (None, "WaitingForYou") => "waiting",
            (None, "Failed" | "Stopped") => "failed",
            (None, _) => "ended",
        };
        let mut change = Map::new();
        change.insert("sequence".to_string(), json!(sequence));
        change.insert("taskId".to_string(), json!(task.id.to_string()));
        change.insert(
            "repositoryName".to_string(),
            json!(repository_name.cloned().unwrap_or_default()),
        );
        change.insert("state".to_string(), json!(change_state));
        // The pull request, for a reader who may read its repository.
        let link = pull_request
            .filter(|_| repository_name.is_some())
            .and_then(|pull_request| {
                pull_request
                    .url
                    .as_deref()
                    .filter(|url| !url.is_empty())
                    .map(|url| (url, pull_request.number))
            });
        if let Some((url, number)) = link {
            change.insert("pullRequestUrl".to_string(), json!(url));
            if let Some(number) = number.filter(|number| *number != 0) {
                change.insert("pullRequestNumber".to_string(), json!(number));
            }
        }
        changes.push((*sequence, Value::Object(change)));
    }
    changes.sort_by_key(|(sequence, _)| *sequence);
    let changes: Vec<Value> = changes.into_iter().map(|(_, change)| change).collect();
    Ok(json!({ "changes": changes }))
}

/// What OneUptime asks of Code on its own, for the lasting pull request of a fix's step a GitOps
/// controller puts back (`GitOpsLastingFixTrigger`, [`crate::auto_remediation::lasting_fix`]):
/// nobody asked, so each is read as OneUptime, held to the project's plan.
impl CodeTaskApiState {
    /// The project's repositories AI can work in - of `allowed`, when given - ranked as the code
    /// that declares the workload `git_ops` names, or `watch` watched
    /// (`DeclaredCodeOwner.findGitOpsCandidates`).
    pub(crate) async fn git_ops_owner_candidates(
        &self,
        project_id: Uuid,
        git_ops: Option<&CommandGitOps>,
        watch: Option<&RevertWatch>,
        allowed: Option<&HashSet<Uuid>>,
    ) -> Result<Vec<DeclaredCodeOwnerCandidate>, DbError> {
        find_git_ops_candidates(self, project_id, git_ops, watch, allowed).await
    }

    /// The repository `repository_id` of the project, as OneUptime reads it; none when it is not
    /// the project's, or is gone.
    pub(crate) async fn repository_as_oneuptime(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<Repository>, DbError> {
        let root = InteractionProps::root();
        match self
            .access(&root, project_id)
            .get_readable_repository(repository_id)
            .await
        {
            Ok(repository) => Ok(Some(repository)),
            Err(DbError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Why AI cannot work in `repository` for OneUptime now, held to the project's plan
    /// (`CodeTaskGate.getBlocker` with the project's `CurrentPlan`), or none.
    pub(crate) async fn blocker_as_oneuptime(
        &self,
        project_id: Uuid,
        repository: &Repository,
    ) -> Option<String> {
        let mut props = InteractionProps::root();
        if let Ok(Some(plan)) = self
            .resolver
            .get_current_plan(&project_id.to_string())
            .await
        {
            props.current_plan = Some(plan.plan);
            props.is_subscription_unpaid = plan.is_subscription_unpaid;
        }
        self.gate()
            .blocker(&props, project_id, Some(repository), true)
            .await
            .map(|blocker| blocker.message)
    }

    /// The incident or alert of a fix, as a Code task's context reads it, read as OneUptime:
    /// nothing when it cannot be - the request says what to change; the record only adds why.
    pub(crate) async fn record_context_as_oneuptime(
        &self,
        project_id: Uuid,
        subject: crate::auto_remediation::suggestion::Subject,
    ) -> Vec<Value> {
        let (kind, id) = match subject {
            crate::auto_remediation::suggestion::Subject::Incident(id) => ("Incident", id),
            crate::auto_remediation::suggestion::Subject::Alert(id) => ("Alert", id),
        };
        let root = InteractionProps::root();
        let built = ContextBuilder {
            db: &self.db,
            props: &root,
            project_id,
            telemetry: self.telemetry.as_deref(),
            source_maps: Some(&self.pool),
        }
        .build(&[ContextInput::Record { kind, id }])
        .await;
        built.unwrap_or_else(|error| {
            tracing::debug!(
                %error,
                "the fix's record could not be added to its lasting pull request's task"
            );
            Vec::new()
        })
    }

    /// Starts the Code task OneUptime asks on its own for the step `declared` of a fix, in the
    /// repository `repository_id` (`CodeTaskRuns.startForDeclaredCodeChange`): nobody typed it,
    /// it is linked to the fix, and written with `llm_provider_id` when the rules pick one. Its
    /// id.
    pub(crate) async fn start_declared_code_change(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
        message: &str,
        context: Vec<Value>,
        declared: &DeclaredCodeChangeTaskContext,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Uuid, DbError> {
        let message = read_message(Some(&Value::String(message.to_string())))?;
        start_task(
            self,
            project_id,
            StartedTask {
                user_id: None,
                repository_id,
                message: &message,
                context,
                ai_insight_id: None,
                holds_to: &[],
                base_branch: None,
                links: TurnLinks {
                    auto_remediation_suggestion_id: Some(declared.suggestion_id),
                    llm_provider_id,
                    task_context: Map::from_iter([(
                        "declaredCodeChange".to_string(),
                        declared.to_json(),
                    )]),
                    ..TurnLinks::default()
                },
            },
        )
        .await
    }

    /// The Dashboard's page of the Code task `task_id` (`getCodeTaskPageUrl`).
    pub(crate) fn code_task_page_url(&self, project_id: Uuid, task_id: Uuid) -> String {
        task_page_url(self, project_id, task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_a_whole_number_from_one_given_as_a_number_or_as_text() {
        for (raw, step) in [
            (json!(1), Some(1)),
            (json!(3.0), Some(3)),
            (json!("2"), Some(2)),
            (json!(" 4 "), Some(4)),
            (json!("0x2"), Some(2)),
            (json!("1e1"), Some(10)),
            (json!(0), None),
            (json!(-1), None),
            (json!(1.5), None),
            (json!(""), None),
            (json!("  "), None),
            (json!("two"), None),
            (json!(true), None),
            (json!(null), None),
            (json!([1]), None),
            (json!(9_007_199_254_740_992_u64), None),
        ] {
            assert_eq!(read_sequence(Some(&raw)).ok(), step, "{raw}");
        }
        assert!(matches!(
            read_sequence(None),
            Err(DbError::BadData(message)) if message == DECLARED_CODE_SEQUENCE_MESSAGE
        ));
    }

    #[test]
    fn a_person_signed_in_names_the_project_they_ask_in() {
        let anonymous = InteractionProps::default();
        assert!(matches!(
            signed_in_project(&anonymous),
            Err(DbError::NotAuthenticated(_))
        ));
        let person = InteractionProps {
            user_id: Some("b9a0f0c4-8a39-4bd6-9d39-2d8f41a7f1a1".to_string()),
            ..InteractionProps::default()
        };
        assert!(matches!(
            signed_in_project(&person),
            Err(DbError::BadData(message)) if message == TENANT_REQUIRED_MESSAGE
        ));
        let in_project = InteractionProps {
            tenant_id: Some("5B0B9B9E-3F1F-4A3D-9E0E-7F8B7A1C2D3E".to_string()),
            ..person
        };
        assert_eq!(
            signed_in_project(&in_project).ok(),
            Uuid::parse_str("5b0b9b9e-3f1f-4a3d-9e0e-7f8b7a1c2d3e").ok()
        );
    }

    #[test]
    fn a_fix_for_an_incident_and_an_alert_acts_on_both_products() -> Result<(), uuid::Error> {
        let incident = Uuid::parse_str("5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11")?;
        let alert = Uuid::parse_str("8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d")?;
        let fix = Fix {
            id: Uuid::nil(),
            incident_id: Some(incident),
            alert_id: Some(alert),
        };
        assert_eq!(fix.products(), [ProductKey::Incidents, ProductKey::Alerts]);
        assert_eq!(fix.subject(), Some(Subject::Incident(incident)));
        let for_alert = Fix {
            incident_id: None,
            ..fix
        };
        assert_eq!(for_alert.subject(), Some(Subject::Alert(alert)));
        assert_eq!(for_alert.subject().map(Subject::word), Some("alert"));
        assert_eq!(for_alert.products(), [ProductKey::Alerts]);
        let for_nothing = Fix {
            alert_id: None,
            ..for_alert
        };
        assert_eq!(for_nothing.subject(), None);
        assert!(for_nothing.products().is_empty());
        Ok(())
    }
}

#[cfg(test)]
#[path = "declared_code_changes_tests.rs"]
mod coverage_tests;
