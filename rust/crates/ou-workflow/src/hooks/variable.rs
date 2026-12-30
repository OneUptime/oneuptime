//! The hooks of `WorkflowVariable` (Node's `WorkflowVariableService`):
//!
//! - A variable is Static, holding its value, or OAuth 2.0, holding the settings OneUptime
//!   fetches its access token with; each is checked, and tidied, as Node checks it.
//! - A secret variable cannot be un-marked, and a variable never takes another's name.
//! - A variable of a workflow that runs with more than the default permissions is changed only
//!   by those who may change the workflow, who become the workflow's giver
//!   (`holdVariablesToWorkflowHolders`, `renewGivers`).
//! - The live schedules that name a variable move when its name or value changes, and an OAuth
//!   2.0 variable whose settings change forgets the token it fetched.

use std::fmt;

use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, PostgresErrorTranslator, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{id_in, schedules, table, WorkflowHookDeps};
use crate::js;
use crate::principal::RunAsKind;
use crate::run_as::{self, RunAsAction, RunAsGiver};

/// A variable that holds its own value (`WorkflowVariableType.Static`).
const STATIC: &str = "Static";
/// A variable whose value is the access token OneUptime fetches (`WorkflowVariableType.OAuth2`).
const OAUTH2: &str = "OAuth 2.0";
/// `OAuth2GrantType`.
const CLIENT_CREDENTIALS: &str = "Client Credentials";
const REFRESH_TOKEN: &str = "Refresh Token";
/// `OAuth2ClientAuthenticationMethod`, the default first
/// (`DEFAULT_OAUTH2_CLIENT_AUTHENTICATION_METHOD`).
const CLIENT_AUTHENTICATION_METHODS: [&str; 2] = ["HTTP Basic Header", "Request Body"];
/// The token request's own parameters, never an additional one
/// (`RESERVED_OAUTH2_TOKEN_REQUEST_PARAMETERS`).
const RESERVED_PARAMETERS: [&str; 5] = [
    "grant_type",
    "client_id",
    "client_secret",
    "refresh_token",
    "scope",
];

/// The names a write gives a variable's workflow (`WORKFLOW_KEYS`).
const WORKFLOW_KEYS: [&str; 2] = ["workflowId", "workflow"];
/// The columns a schedule names a variable by, or reads (`SCHEDULE_VALUE_COLUMNS`).
const SCHEDULE_VALUE_COLUMNS: [&str; 2] = ["name", "content"];
/// The OAuth 2.0 settings a person edits (`OAUTH2_EDITABLE_SETTINGS_COLUMNS`).
pub const OAUTH2_EDITABLE_SETTINGS_COLUMNS: [&str; 7] = [
    "oauthTokenUrl",
    "oauthClientId",
    "oauthClientSecret",
    "oauthRefreshToken",
    "oauthScope",
    "oauthAdditionalParameters",
    "oauthClientAuthenticationMethod",
];
/// Every OAuth 2.0 column (`OAUTH2_COLUMNS`).
pub const OAUTH2_COLUMNS: [&str; 13] = [
    "oauthTokenUrl",
    "oauthClientId",
    "oauthClientSecret",
    "oauthRefreshToken",
    "oauthScope",
    "oauthAdditionalParameters",
    "oauthClientAuthenticationMethod",
    "oauthGrantType",
    "oauthAccessToken",
    "oauthAccessTokenExpiresAt",
    "oauthLastRefreshedAt",
    "oauthLastRefreshError",
    "oauthLastRefreshErrorAt",
];
/// The token an OAuth 2.0 variable fetched, and what its last fetch said
/// (`CLEARED_OAUTH2_TOKEN_STATE`).
const OAUTH2_TOKEN_STATE_COLUMNS: [&str; 5] = [
    "oauthAccessToken",
    "oauthAccessTokenExpiresAt",
    "oauthLastRefreshedAt",
    "oauthLastRefreshError",
    "oauthLastRefreshErrorAt",
];
/// Where an update's `on_update_permitted` leaves the workflows it held the update to, for its
/// `on_update_success` (Node's `raisedWorkflowsOfUpdates`): taken out of every update first,
/// so no caller writes it.
const RAISED_WORKFLOWS: &str = "workflowVariable.raisedWorkflowIds";

const TOKEN_URL_REQUIRED: &str = "Token URL is required for an OAuth 2.0 variable.";
const TOKEN_URL_SCHEME: &str = "The token URL must start with https:// (or http:// for an identity provider on your own network).";
const CLIENT_ID_REQUIRED: &str = "Client ID is required for an OAuth 2.0 variable.";
const CLIENT_AUTHENTICATION_REFUSAL: &str =
    "Client authentication must be HTTP Basic Header or Request Body.";

/// The hooks of `WorkflowVariable` (`WorkflowVariableService`).
#[derive(Debug)]
pub struct WorkflowVariableHooks {
    deps: WorkflowHookDeps,
}

impl WorkflowVariableHooks {
    /// The hooks, with what they need.
    pub fn new(deps: WorkflowHookDeps) -> Self {
        Self { deps }
    }

    /// Refuses a caller who may not change the variables of each workflow of `workflow_ids`,
    /// holding raised workflows to their holders and default-permission workflows to unblocked
    /// project-wide variable holders, and answers the raised workflows
    /// (`holdVariablesToWorkflowHolders`). OneUptime changes any.
    async fn hold_to_workflow_holders(
        &self,
        ctx: &HookContext<'_>,
        workflow_ids: Vec<Option<String>>,
        props: &InteractionProps,
        default_accepted: &[&str],
    ) -> Result<Vec<String>, DbError> {
        if props.is_root {
            return Ok(Vec::new());
        }
        let mut ids: Vec<String> = Vec::new();
        for id in workflow_ids.into_iter().flatten() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let limit = ids.len() as u32;
        let query = object(json!({ "_id": { "_type": "Includes", "value": ids } }));
        let select = object(json!({
            "_id": true, "projectId": true, "runAs": true, "runAsCustomRoleId": true
        }));
        let workflows = ctx
            .service
            .find_by(
                table("Workflow")?,
                query,
                Some(&select),
                None,
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let mut raised = Vec::new();
        let workflows = workflows.into_iter().filter_map(|workflow| {
            Some((
                id_in(&workflow, "_id")?,
                id_in(&workflow, "projectId")?,
                workflow,
            ))
        });
        for (id, project_id, workflow) in workflows {
            // A workflow that runs with the default permissions acts on the whole project, so its
            // variables are held to unblocked project-wide variable holders, without recording a
            // giver on the workflow.
            if run_as::read_run_as(workflow.get("runAs")) == Some(RunAsKind::Default) {
                if !run_as::holds_unblocked_project_wide(props, &project_id, default_accepted) {
                    return Err(DbError::NotAuthorized(
                        run_as::DEFAULT_CHANGE_REFUSED_MESSAGE.to_string(),
                    ));
                }
                continue;
            }
            let role_id = id_in(&workflow, "runAsCustomRoleId");
            run_as::assert_may_act(
                ctx.service,
                workflow.get("runAs"),
                role_id.as_deref(),
                &project_id,
                props,
                RunAsAction::ChangeVariable,
            )
            .await?;
            raised.push(id);
        }
        Ok(raised)
    }

    /// Records the caller as the giver of `workflow_ids`, when it may give (`renewGivers`): a
    /// failure is logged, never the caller's.
    async fn renew_givers(&self, workflow_ids: &[String], props: &InteractionProps) {
        let Some(giver) = RunAsGiver::of(props).filter(|_| !workflow_ids.is_empty()) else {
            return;
        };
        if let Err(error) = run_as::record_run_as_given(&self.deps.pool, workflow_ids, &giver).await
        {
            tracing::error!("Could not record who gave workflows their permissions after a change to their variables: {error}");
        }
    }

    /// Moves the live schedules that name the variables `variable_ids`, as they are now
    /// (`moveSchedulesNaming`): a failure is logged, and the schedule reconciler moves them
    /// within the hour.
    async fn move_schedules_naming(&self, ctx: &HookContext<'_>, variable_ids: &[String]) {
        let query = object(json!({ "_id": { "_type": "Includes", "value": variable_ids } }));
        let select =
            object(json!({ "_id": true, "name": true, "workflowId": true, "projectId": true }));
        let limit = variable_ids.len() as u32;
        let root = InteractionProps::root();
        match ctx.service.find_by(ctx.table, query, Some(&select), None, 0, limit, &root, false).await {
            Ok(found) => schedules::move_schedules_naming(ctx.service, &self.deps.notice, &found.rows).await,
            Err(error) => tracing::error!("Could not move the schedules that name the workflow variables just saved; the schedule reconciler moves them within the hour: {error}"),
        }
    }
}

/// The permissions that create a project's global variables (`{{global.variables.*}}`) across
/// the whole project (`GLOBAL_CREATE_PERMISSIONS`).
const GLOBAL_CREATE_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "WorkflowAdmin",
    "CreateWorkflowVariable",
];

/// The permissions that change one (`GLOBAL_UPDATE_PERMISSIONS`).
pub(crate) const GLOBAL_UPDATE_PERMISSIONS: [&str; 4] = [
    "ProjectOwner",
    "ProjectAdmin",
    "WorkflowAdmin",
    "EditWorkflowVariable",
];

/// The permissions that delete one (`GLOBAL_DELETE_PERMISSIONS`).
const GLOBAL_DELETE_PERMISSIONS: [&str; 4] = [
    "ProjectOwner",
    "ProjectAdmin",
    "WorkflowAdmin",
    "DeleteWorkflowVariable",
];

/// Why a caller may not write a project's global variables
/// (`getGlobalWorkflowVariableRefusedMessage`).
pub const GLOBAL_VARIABLE_REFUSED_MESSAGE: &str = "A project's global variables are read by every workflow that runs with the project's default permissions, which act on every record of the project, so changing one takes a permission that does so across the whole project - Project Owner, Project Admin, Workflow Admin or the variable's own create, edit or delete permission - with no label scope, owned-only scope or team block narrowing it.";

/// Refuses `props` writing a project's global workflow variable (`workflowId` null): every
/// workflow that runs with the default permissions reads it, so a caller narrowed to some
/// labels, to what it owns or blocked by a team may not change one. A workflow's own variable
/// asks nothing here: the workflow's own Run As holds it.
pub(crate) fn assert_may_write_global_variables(
    workflow_id: Option<&str>,
    project_id: Option<&str>,
    props: &InteractionProps,
    accepted: &[&str],
) -> Result<(), DbError> {
    if workflow_id.is_some() || props.is_root || props.is_master_admin {
        return Ok(());
    }
    let project = project_id
        .map(str::to_string)
        .or_else(|| props.normalized_tenant_id());
    match project {
        Some(project) if run_as::holds_unblocked_project_wide(props, &project, accepted) => Ok(()),
        _ => Err(DbError::NotAuthorized(
            GLOBAL_VARIABLE_REFUSED_MESSAGE.to_string(),
        )),
    }
}

#[async_trait]
impl ModelHooks for WorkflowVariableHooks {
    /// A variable's name is held unique here, in these words (`getUniqueColumnsCheckedOnUpdate`).
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }

    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_new_variable(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let create_by = &on_create.create_by;
        let workflow_id =
            ou_db_pg::relation_id::read_consistent(&create_by.data, &WORKFLOW_KEYS, "Workflow")?;
        let project_id = id_in(&create_by.data, "projectId");
        assert_may_write_global_variables(
            workflow_id.as_deref(),
            project_id.as_deref(),
            &create_by.props,
            &GLOBAL_CREATE_PERMISSIONS,
        )?;
        let raised = self
            .hold_to_workflow_holders(
                &ctx,
                vec![workflow_id],
                &create_by.props,
                &GLOBAL_CREATE_PERMISSIONS,
            )
            .await?;
        on_create.carry_forward = CarryForward::new(raised);
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let raised = on_create
            .carry_forward
            .get::<Vec<String>>()
            .cloned()
            .unwrap_or_default();
        self.renew_givers(&raised, &on_create.create_by.props).await;
        if let Some(id) = id_in(&created, "_id") {
            self.move_schedules_naming(&ctx, &[id]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        update_by.misc_data_props.remove(RAISED_WORKFLOWS);
        let data = &update_by.data;
        let new_name = match data.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => Some(name.clone()),
            Some(_) => return Err(bad_data("Workflow variable name must be text.")),
        };
        let is_declassifying = data
            .get("isSecret")
            .is_some_and(|value| !value.is_null() && !is_secret_value(value));
        let touches_type_dependent_columns = data.contains_key("content")
            || OAUTH2_COLUMNS
                .iter()
                .any(|column| data.contains_key(*column));
        if new_name.is_none() && !is_declassifying && !touches_type_dependent_columns {
            return Ok(OnUpdate::new(update_by));
        }
        let select = object(json!({
            "_id": true, "name": true, "isSecret": true, "projectId": true, "workflowId": true,
            "variableType": true, "oauthGrantType": true, "oauthTokenUrl": true,
            "oauthClientId": true, "oauthClientSecret": true, "oauthRefreshToken": true,
            "oauthScope": true, "oauthAdditionalParameters": true,
            "oauthClientAuthenticationMethod": true
        }));
        let items = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let secret = items
            .iter()
            .find(|item| item.get("isSecret").is_some_and(is_secret_value));
        if let (true, Some(item)) = (is_declassifying, secret) {
            return Err(bad_data(&format!("\"{}\" is marked secret, and a secret variable cannot be un-marked. Its value is redacted from workflow run logs, and clearing the flag would publish that value to the logs of every later run. Delete the variable and create it again if it should no longer be secret.", template_text(item.get("name")))));
        }
        let invalidate = match touches_type_dependent_columns {
            true => apply_oauth_update_rules(&mut update_by.data, &items)?,
            false => Vec::new(),
        };
        let carry_forward = CarryForward::new(invalidate);
        let Some(new_name) = new_name else {
            return Ok(OnUpdate::with_carry_forward(update_by, carry_forward));
        };
        if items.len() > 1 {
            return Err(bad_data(&format!("Cannot rename {} workflow variables to \"{new_name}\" at once. Variable names must be unique.", items.len())));
        }
        for item in &items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            if !name.is_empty() && name.to_lowercase() == new_name.to_lowercase() {
                continue;
            }
            let project_id = id_in(item, "projectId").ok_or(bad_data(
                "This workflow variable cannot be renamed because it is not attached to a project.",
            ))?;
            let workflow_id = id_in(item, "workflowId");
            let scope = (Some(project_id.as_str()), workflow_id.as_deref());
            if let Some(holder) = self
                .find_same_name(&new_name, scope, id_in(item, "_id").as_deref())
                .await?
            {
                // The variable that has the name, where the caller may read it (`NameTakenBy`).
                let taken_by = ctx
                    .service
                    .taken_by(ctx.table, Some(&holder), false, &update_by.props)
                    .await;
                let mut refusal = name_taken(match workflow_id {
                    Some(_) => format!("A workflow variable named \"{new_name}\" already exists on this workflow. Variable names must be unique within a workflow."),
                    None => format!("A global variable named \"{new_name}\" already exists in this project. Global variable names must be unique."),
                });
                if let DbError::NameTaken { taken_by: held, .. } = &mut refusal {
                    *held = Some(Box::new(taken_by));
                }
                return Err(refusal);
            }
        }
        Ok(OnUpdate::with_carry_forward(update_by, carry_forward))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        let select = object(json!({ "_id": true, "workflowId": true, "projectId": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        for row in &rows {
            let workflow_id = id_in(row, "workflowId");
            let project_id = id_in(row, "projectId");
            assert_may_write_global_variables(
                workflow_id.as_deref(),
                project_id.as_deref(),
                &update_by.props,
                &GLOBAL_UPDATE_PERMISSIONS,
            )?;
        }
        let workflow_ids = rows.iter().map(|row| id_in(row, "workflowId")).collect();
        let raised = self
            .hold_to_workflow_holders(
                &ctx,
                workflow_ids,
                &update_by.props,
                &GLOBAL_UPDATE_PERMISSIONS,
            )
            .await?;
        update_by
            .misc_data_props
            .insert(RAISED_WORKFLOWS.to_string(), json!(raised));
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update_by = &mut on_update.update_by;
        let raised = update_by.misc_data_props.remove(RAISED_WORKFLOWS);
        let raised: Vec<String> = raised
            .and_then(|ids| serde_json::from_value(ids).ok())
            .unwrap_or_default();
        let updated: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
        if !updated.is_empty() {
            self.renew_givers(&raised, &update_by.props).await;
        }
        let names_schedules = SCHEDULE_VALUE_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));
        if !updated.is_empty() && names_schedules {
            self.move_schedules_naming(&ctx, &updated).await;
        }
        let invalidate = on_update
            .carry_forward
            .get::<Vec<String>>()
            .cloned()
            .unwrap_or_default();
        let cleared: PgRow = OAUTH2_TOKEN_STATE_COLUMNS
            .iter()
            .map(|c| (c.to_string(), Value::Null))
            .collect();
        let mut props = InteractionProps::root();
        props.ignore_hooks = true;
        for id in updated_ids
            .iter()
            .filter(|id| invalidate.contains(&id.to_string()))
        {
            let written = ctx
                .service
                .update_one_by_id(ctx.table, *id, cleared.clone(), None, &props)
                .await;
            if let Err(error) = written {
                tracing::error!("Could not clear the cached OAuth token of workflow variable {id} after its settings changed: {error}");
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let select = object(json!({ "_id": true, "workflowId": true, "projectId": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        for row in &rows {
            let workflow_id = id_in(row, "workflowId");
            let project_id = id_in(row, "projectId");
            assert_may_write_global_variables(
                workflow_id.as_deref(),
                project_id.as_deref(),
                &delete_by.props,
                &GLOBAL_DELETE_PERMISSIONS,
            )?;
        }
        let workflow_ids = rows.iter().map(|row| id_in(row, "workflowId")).collect();
        let raised = self
            .hold_to_workflow_holders(
                &ctx,
                workflow_ids,
                &delete_by.props,
                &GLOBAL_DELETE_PERMISSIONS,
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(raised),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let raised = on_delete
            .carry_forward
            .get::<Vec<String>>()
            .cloned()
            .unwrap_or_default();
        self.renew_givers(&raised, &on_delete.delete_by.props).await;
        Ok(())
    }
}

impl WorkflowVariableHooks {
    /// The variable of the project and workflow (a global one: none) that has `name`, other than
    /// the variable `id`: its id. Names are compared as Node compares them
    /// (`QueryHelper.findWithSameText`): lower-cased, and the name trimmed.
    async fn find_same_name(
        &self,
        name: &str,
        (project_id, workflow_id): (Option<&str>, Option<&str>),
        id: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        sqlx::query_scalar(
            "SELECT \"_id\"::text FROM \"WorkflowVariable\" WHERE LOWER(\"name\") = $1 \
             AND \"projectId\" IS NOT DISTINCT FROM $2::uuid \
             AND \"workflowId\" IS NOT DISTINCT FROM $3::uuid \
             AND ($4::uuid IS NULL OR \"_id\" <> $4::uuid) AND \"deletedAt\" IS NULL \
             ORDER BY \"_id\" LIMIT 1",
        )
        .bind(js::js_trim(&name.to_lowercase()))
        .bind(project_id)
        .bind(workflow_id)
        .bind(id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some("WorkflowVariable")))
    }
}

/// Checks and tidies a new variable (`onBeforeCreate`): a Static one has a value and no OAuth
/// 2.0 settings; an OAuth 2.0 one has every setting its grant needs, each tidied, and its value
/// is the token OneUptime fetches, kept secret.
fn check_new_variable(data: &mut PgRow) -> Result<(), DbError> {
    let variable_type = data
        .get("variableType")
        .filter(|value| !is_blank(value))
        .cloned();
    let variable_type = variable_type.unwrap_or(json!(STATIC));
    let kind = variable_type
        .as_str()
        .filter(|kind| [STATIC, OAUTH2].contains(kind))
        .ok_or(bad_data("Variable type must be one of: Static, OAuth 2.0."))?;
    data.insert("variableType".to_string(), json!(kind));
    if kind == STATIC {
        if !js::is_truthy(data.get("content").unwrap_or(&Value::Null)) {
            return Err(bad_data("content is required"));
        }
        for column in OAUTH2_COLUMNS {
            data.remove(column);
        }
        return Ok(());
    }
    let grant = data.get("oauthGrantType").and_then(Value::as_str);
    let grant = grant
        .filter(|grant| [CLIENT_CREDENTIALS, REFRESH_TOKEN].contains(grant))
        .map(str::to_string)
        .ok_or(bad_data(
            "OAuth grant type must be one of: Client Credentials, Refresh Token.",
        ))?;
    let token_url = token_url(data.get("oauthTokenUrl"))?;
    data.insert("oauthTokenUrl".to_string(), json!(token_url));
    let client_id = client_id(data.get("oauthClientId"))?;
    data.insert("oauthClientId".to_string(), json!(client_id));
    assert_optional_texts(data)?;
    if grant == CLIENT_CREDENTIALS && is_blank_or_missing(data.get("oauthClientSecret")) {
        return Err(bad_data(
            "Client secret is required for the Client Credentials grant.",
        ));
    }
    if grant != REFRESH_TOKEN {
        data.remove("oauthRefreshToken");
    } else if is_blank_or_missing(data.get("oauthRefreshToken")) {
        return Err(bad_data(
            "Refresh token is required for the Refresh Token grant.",
        ));
    }
    if is_blank_or_missing(data.get("oauthClientSecret")) {
        data.remove("oauthClientSecret");
    }
    let scope = tidy_scope(data.get("oauthScope"));
    data.insert("oauthScope".to_string(), scope);
    let parameters = tidy_parameters(data.get("oauthAdditionalParameters"))?;
    data.insert("oauthAdditionalParameters".to_string(), parameters);
    let method = client_authentication_method(data.get("oauthClientAuthenticationMethod"))?;
    data.insert("oauthClientAuthenticationMethod".to_string(), method);
    data.insert("isSecret".to_string(), Value::Bool(true));
    data.insert("content".to_string(), json!(""));
    Ok(())
}

/// Checks and tidies the OAuth 2.0 settings an update writes to `items`, the variables it
/// changes (`applyOAuthUpdateRules`), and answers the OAuth 2.0 variables whose settings it
/// changes, whose fetched token is then forgotten.
fn apply_oauth_update_rules(data: &mut PgRow, items: &[PgRow]) -> Result<Vec<String>, DbError> {
    let (oauth_items, static_items): (Vec<&PgRow>, Vec<&PgRow>) = items
        .iter()
        .partition(|item| item.get("variableType").and_then(Value::as_str) == Some(OAUTH2));
    if let (true, Some(first)) = (data.contains_key("content"), oauth_items.first()) {
        if !is_blank_or_missing(data.get("content")) {
            return Err(bad_data(&format!("\"{}\" is an OAuth 2.0 variable. Its value is the access token OneUptime fetches from your identity provider, so it cannot be set by hand. Change its OAuth settings or credentials instead.", template_text(first.get("name")))));
        }
        if static_items.is_empty() {
            data.remove("content");
        }
    }
    let provided: Vec<&str> = OAUTH2_COLUMNS
        .into_iter()
        .filter(|column| data.contains_key(*column))
        .collect();
    if provided.is_empty() {
        return Ok(Vec::new());
    }
    if oauth_items.is_empty() {
        for column in provided {
            data.remove(column);
        }
        return Ok(Vec::new());
    }
    if !static_items.is_empty() {
        return Err(bad_data("OAuth settings can only be changed on OAuth 2.0 variables, and this update also matches Static variables. Update them separately."));
    }
    if data.contains_key("oauthTokenUrl") {
        let token_url = token_url(data.get("oauthTokenUrl"))?;
        data.insert("oauthTokenUrl".to_string(), json!(token_url));
    }
    if data.contains_key("oauthClientId") {
        let client_id = client_id(data.get("oauthClientId"))?;
        data.insert("oauthClientId".to_string(), json!(client_id));
    }
    assert_optional_texts(data)?;
    if data.contains_key("oauthScope") {
        let scope = tidy_scope(data.get("oauthScope"));
        data.insert("oauthScope".to_string(), scope);
    }
    if data.contains_key("oauthAdditionalParameters") {
        let parameters = tidy_parameters(data.get("oauthAdditionalParameters"))?;
        data.insert("oauthAdditionalParameters".to_string(), parameters);
    }
    if data.contains_key("oauthClientAuthenticationMethod") {
        let method = client_authentication_method(data.get("oauthClientAuthenticationMethod"))?;
        data.insert("oauthClientAuthenticationMethod".to_string(), method);
    }
    let removes_secret = data.contains_key("oauthClientSecret")
        && is_blank_or_missing(data.get("oauthClientSecret"));
    let refresh_token = data.get("oauthRefreshToken");
    for item in &oauth_items {
        let name = template_text(item.get("name"));
        let grant = item.get("oauthGrantType").and_then(Value::as_str);
        if removes_secret && grant == Some(CLIENT_CREDENTIALS) {
            return Err(bad_data(&format!("The client secret of \"{name}\" cannot be removed: the Client Credentials grant needs one.")));
        }
        let Some(refresh_token) = refresh_token else {
            continue;
        };
        if grant != Some(REFRESH_TOKEN) && !is_blank(refresh_token) {
            return Err(bad_data(&format!(
                "\"{name}\" uses the {} grant, which does not use a refresh token.",
                template_text(item.get("oauthGrantType"))
            )));
        }
        if grant == Some(REFRESH_TOKEN) && is_blank(refresh_token) {
            return Err(bad_data(&format!("The refresh token of \"{name}\" cannot be removed: the Refresh Token grant needs one. Paste a new one to replace it.")));
        }
    }
    if removes_secret {
        data.insert("oauthClientSecret".to_string(), Value::Null);
    }
    if data.get("oauthRefreshToken").is_some_and(is_blank) {
        data.remove("oauthRefreshToken");
    }
    let changes_settings = |item: &&PgRow| {
        OAUTH2_EDITABLE_SETTINGS_COLUMNS.iter().any(|column| {
            data.contains_key(*column)
                && setting(column, data.get(*column)) != setting(column, item.get(*column))
        })
    };
    Ok(oauth_items
        .iter()
        .copied()
        .filter(changes_settings)
        .filter_map(|item| id_in(item, "_id"))
        .collect())
}

/// A setting as an update is compared with what a variable holds
/// (`normalizeSettingForComparison`): its text, trimmed; its additional parameters as Node
/// sends them.
#[derive(PartialEq, Eq)]
enum Setting {
    Text(String),
    Parameters(Map<String, Value>),
}

impl fmt::Debug for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(_) => f.debug_tuple("Text").field(&"[REDACTED]").finish(),
            Self::Parameters(map) => {
                let keys: Vec<&String> = map.keys().collect();
                f.debug_struct("Parameters")
                    .field("keys", &keys)
                    .field("values", &"[REDACTED]")
                    .finish()
            }
        }
    }
}

fn setting(column: &str, value: Option<&Value>) -> Setting {
    if column == "oauthAdditionalParameters" {
        return Setting::Parameters(normalize_additional_parameters(
            value.unwrap_or(&Value::Null),
        ));
    }
    match value {
        None | Some(Value::Null) => Setting::Text(String::new()),
        Some(value) => Setting::Text(js::js_trim(&js::value_to_string(value)).to_string()),
    }
}

/// The token URL a variable fetches its token from, trimmed (`getTokenUrlError`): an address
/// that starts with `https://` or `http://`.
fn token_url(value: Option<&Value>) -> Result<String, DbError> {
    let value = value.map(|value| ou_db_pg::unwrap_typed_wire_scalar(value).unwrap_or_default());
    let text = match &value {
        Some(value @ (Value::String(_) | Value::Array(_) | Value::Object(_))) => {
            js::value_to_string(value)
        }
        _ => String::new(),
    };
    let text = js::js_trim(&text);
    if text.is_empty() {
        return Err(bad_data(TOKEN_URL_REQUIRED));
    }
    let parsed = url::Url::parse(text)
        .map_err(|_| bad_data(&format!("\"{text}\" is not a valid token URL.")))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(bad_data(TOKEN_URL_SCHEME));
    }
    Ok(text.to_string())
}

/// The client ID, trimmed: text that is not blank.
fn client_id(value: Option<&Value>) -> Result<String, DbError> {
    let client_id = value
        .and_then(Value::as_str)
        .map(js::js_trim)
        .unwrap_or_default();
    match client_id.is_empty() {
        true => Err(bad_data(CLIENT_ID_REQUIRED)),
        false => Ok(client_id.to_string()),
    }
}

/// Refuses a client secret, refresh token or scope that is not text (`assertOptionalText`).
fn assert_optional_texts(data: &PgRow) -> Result<(), DbError> {
    let texts = [
        ("oauthClientSecret", "Client secret"),
        ("oauthRefreshToken", "Refresh token"),
        ("oauthScope", "Scope"),
    ];
    for (column, label) in texts {
        if data
            .get(column)
            .is_some_and(|value| !value.is_null() && !value.is_string())
        {
            return Err(bad_data(&format!("{label} must be text.")));
        }
    }
    Ok(())
}

/// The scope, trimmed: none when blank.
fn tidy_scope(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_str).map(js::js_trim) {
        Some(scope) if !scope.is_empty() => json!(scope),
        _ => Value::Null,
    }
}

/// The additional parameters, as the token request sends them: none when blank.
fn tidy_parameters(value: Option<&Value>) -> Result<Value, DbError> {
    if let Some(error) = additional_parameters_error(value) {
        return Err(bad_data(&error));
    }
    Ok(match value {
        Some(value) if !is_blank(value) => Value::Object(normalize_additional_parameters(value)),
        _ => Value::Null,
    })
}

/// How the client authenticates: HTTP Basic Header when blank.
fn client_authentication_method(value: Option<&Value>) -> Result<Value, DbError> {
    if is_blank_or_missing(value) {
        return Ok(json!(CLIENT_AUTHENTICATION_METHODS[0]));
    }
    value
        .filter(|value| {
            value
                .as_str()
                .is_some_and(|method| CLIENT_AUTHENTICATION_METHODS.contains(&method))
        })
        .cloned()
        .ok_or(bad_data(CLIENT_AUTHENTICATION_REFUSAL))
}

/// The additional parameters a token request sends (`normalizeOAuth2AdditionalParameters`):
/// each text, number or true/false under its trimmed name, as text, but for a name the request
/// sets itself.
fn normalize_additional_parameters(value: &Value) -> Map<String, Value> {
    let mut normalized = Map::new();
    let Value::Object(parameters) = value else {
        return normalized;
    };
    for (raw_key, raw_value) in parameters {
        let key = js::js_trim(raw_key);
        let sendable = matches!(
            raw_value,
            Value::String(_) | Value::Number(_) | Value::Bool(_)
        );
        if sendable && !key.is_empty() && !is_reserved(key) {
            normalized.insert(key.to_string(), json!(js::value_to_string(raw_value)));
        }
    }
    normalized
}

/// Why additional parameters cannot be kept, if they cannot
/// (`getOAuth2AdditionalParametersError`).
fn additional_parameters_error(value: Option<&Value>) -> Option<String> {
    let parameters = match value {
        None | Some(Value::Null) => return None,
        Some(Value::Object(parameters)) => parameters,
        Some(_) => {
            return Some("Additional parameters must be a set of names and values.".to_string())
        }
    };
    parameters.iter().find_map(|(raw_key, raw_value)| {
        let key = js::js_trim(raw_key);
        match () {
            _ if key.is_empty() => Some("Every additional parameter needs a name.".to_string()),
            _ if is_reserved(key) => Some(format!("\"{key}\" cannot be set as an additional parameter - OneUptime sets it from the variable's other settings.")),
            _ if matches!(raw_value, Value::Array(_) | Value::Object(_)) => Some(format!("The additional parameter \"{key}\" must be text, a number or true/false.")),
            _ => None,
        }
    })
}

/// Whether a parameter name is one the token request sets itself.
fn is_reserved(key: &str) -> bool {
    RESERVED_PARAMETERS.contains(&key.to_lowercase().as_str())
}

/// Node's `isBlank`: nothing, text of white space alone, or an object with no keys.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => js::js_trim(text).is_empty(),
        Value::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

/// `isBlank` of a value an update or a create may leave out.
fn is_blank_or_missing(value: Option<&Value>) -> bool {
    value.is_none_or(is_blank)
}

/// Whether a value marks a variable secret, read as Node stores a true/false column
/// (`toStoredBoolean(value) === true`): true, 1, or text that reads as true (`1`, `on`, and
/// the start of `true` or `yes`).
fn is_secret_value(value: &Value) -> bool {
    match value {
        Value::Bool(secret) => *secret,
        Value::Number(number) => number.as_f64() == Some(1.0),
        Value::String(text) => {
            let text = text
                .trim_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r'])
                .to_lowercase();
            !text.is_empty()
                && (text == "1"
                    || text == "on"
                    || "true".starts_with(&text)
                    || "yes".starts_with(&text))
        }
        _ => false,
    }
}

/// A value as a JavaScript template literal writes it: `undefined` when there is none.
fn template_text(value: Option<&Value>) -> String {
    value.map_or("undefined".to_string(), js::value_to_string)
}

/// A name another variable holds (`NameTakenException`).
fn name_taken(message: String) -> DbError {
    DbError::NameTaken {
        message,
        key_columns: Vec::new(),
        constraint: None,
        taken_by: None,
    }
}

fn bad_data(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_secret_value_matches_stored_boolean_rules() {
        for truthy in [
            json!(true),
            json!(1),
            json!(1.0),
            json!("1"),
            json!("on"),
            json!("ON"),
            json!("true"),
            json!("tr"),
            json!("t"),
            json!("yes"),
            json!("ye"),
            json!("y"),
            json!(" \ttrue\r\n "),
        ] {
            assert!(is_secret_value(&truthy), "expected secret for {truthy}");
        }
        for falsy in [
            json!(false),
            json!(0),
            json!(2),
            json!(""),
            json!("   "),
            json!("0"),
            json!("off"),
            json!("false"),
            json!("no"),
            json!("true1"),
            json!(null),
            json!([]),
            json!({}),
        ] {
            assert!(!is_secret_value(&falsy), "expected non-secret for {falsy}");
        }
    }
}
