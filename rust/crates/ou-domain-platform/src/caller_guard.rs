//! Caller authentication, tenant membership, server product switches, project plan gates, and
//! RBAC checks enforced ahead of platform routes.
//!
//! Each route declares a [`CallerGuard`] specifying what it asks of its caller first, in order:
//! signed in, naming a project they belong to, holding the required role, with the server product
//! switch on and the required billing plan active. Refusals are formatted in Node's exact words
//! and envelope (`{ error }` for Express error-handler routes, `{ message }` for routes that send
//! their own refusals).
//!
//! If a server is constructed without a backing store (for example, an in-memory test store with
//! no PostgreSQL pool) or without optional OneUptime AI configuration, a caller who passes the
//! guard receives a truthful [`STORE_UNAVAILABLE`] or [`AI_UNAVAILABLE`] response in the route's
//! envelope rather than a stale migration refusal.

use crate::rule_run_permission::assert_can_run_rule;
use crate::state::PlatformDomainState;
use crate::workspace_routes::ChannelRecordType;
use crate::{check_feature_is_on_plan, PlatformError, RequestHeaders};
use axum::extract::OriginalUri;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::table_permission::{
    block_refusal_clause, missing_permission_refusal, TitledPermission,
};
use ou_db_pg::{
    find_table, operational_wildcard_for, DatabaseRequestType, DbError, HeldPermissions,
    InteractionProps, PlanType, RbacEngine, UserType, OPERATIONAL_RESOURCE_WILDCARDS,
};
use ou_schema_ir::find_ch_table;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// What a caller with no credential is refused with
/// (`AUTHENTICATION_REQUIRED_MESSAGE`).
pub const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `assertAuthenticatedProjectMember` and `assertAuthenticatedProjectPrincipal`
/// without a `tenantid`.
pub const PROJECT_ID_REQUIRED: &str = "Project ID is required";

/// `assertTenantScoped` without a `tenantid`.
pub const PROJECT_ID_REQUIRED_IN_HEADER: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// A telemetry route's own refusal of a request without a `tenantid`.
pub const PROJECT_NOT_FOUND_IN_REQUEST: &str = "Project not found in request";

/// `assertAuthenticatedProjectMember` and `assertAuthenticatedProjectPrincipal`
/// of a caller who is not of the project.
pub const NOT_AUTHORIZED_FOR_PROJECT: &str =
    "You are not authorized to access this project's data.";

/// `DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`.
pub const READ_ONLY_CREDENTIAL: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

/// `PermissionHelper.getTitle` of the permissions the models a route checks
/// with `assertCanReadTable` or `assertCanCreateTable` accept: what a
/// refusal of a block calls the permission blocked.
const PERMISSION_TITLES: &[(&str, &str)] = &[
    ("ProjectOwner", "Project Owner"),
    ("ProjectAdmin", "Project Admin"),
    ("ProjectMember", "Project Member"),
    ("CreateDashboard", "Create Dashboard"),
    ("DashboardAdmin", "Dashboard Admin"),
    ("SettingsAdmin", "Settings Admin"),
    ("SettingsMember", "Settings Member"),
    (
        "CreateWorkspaceNotificationRule",
        "Create Workspace Notification Rule",
    ),
    ("SecurityAdmin", "Security Admin"),
    ("SecurityMember", "Security Member"),
    ("SecurityViewer", "Security Viewer"),
    ("CreateProjectDetectionRule", "Create Detection Rule"),
    ("ReadProjectDetectionRule", "Read Detection Rule"),
    ("EditProjectDetectionRule", "Edit Detection Rule"),
    ("ReadSecurityCase", "Read Security Case"),
    ("CreateSecurityPlaybook", "Create Security Playbook"),
    ("ReadSecurityPlaybook", "Read Security Playbook"),
    ("CreateSecurityBlock", "Create Security Block"),
    ("ReadSecurityBlock", "Read Security Block"),
    (
        "ReadSecurityUserErasureRequest",
        "Read Security Erasure Request",
    ),
    (
        "CreateDataSecurityCustomDataType",
        "Create Custom Data Type",
    ),
];

/// What a refusal of a block calls `permission`.
pub fn permission_title(permission: &str) -> &str {
    PERMISSION_TITLES
        .iter()
        .find(|&&(name, _)| name == permission)
        .map_or(permission, |&(_, title)| title)
}

/// How a route answers what it refuses, as Node's route answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Envelope {
    /// Thrown to Express's error handler (`next(err)`): `{ error }`, with
    /// the exception's status.
    Thrown,
    /// Sent by the route itself (`Response.sendErrorResponse`):
    /// `{ message }`, with the exception's status.
    Sent,
    /// A press of a button in Mattermost, which Node answers 200 with
    /// `{ ephemeral_text }` whatever went wrong.
    MattermostPress,
    /// A dialog submitted in Mattermost, answered 200 with `{ error }`.
    MattermostDialog,
    /// The data product badge, which answers whatever goes wrong in its
    /// handler as a 500 in plain text.
    PlainText,
}

impl Envelope {
    /// The answer to a refusal Node's route makes with `code`.
    fn answer(self, code: ExceptionCode, message: &str) -> Response {
        let message = message.to_string();
        match self {
            Self::Thrown => PlatformError::Thrown { code, message }.into_response(),
            Self::Sent => PlatformError::Refused { code, message }.into_response(),
            Self::MattermostPress => Json(json!({ "ephemeral_text": message })).into_response(),
            Self::MattermostDialog => Json(json!({ "error": message })).into_response(),
            Self::PlainText => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                )],
                message,
            )
                .into_response(),
        }
    }
}

/// A model a check asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// A PostgreSQL model, by its table's name.
    Table(&'static str),
    /// A ClickHouse model, by its table's name.
    Analytics(&'static str),
}

impl Model {
    /// The permissions the model accepts for `op` (`getCreatePermissions()`
    /// and its kin). A model this build does not know accepts none.
    pub fn permissions(self, op: DatabaseRequestType) -> &'static [&'static str] {
        match self {
            Self::Table(name) => {
                find_table(name).map_or(&[], |table| RbacEngine::table_permissions(table, op))
            }
            Self::Analytics(name) => find_ch_table(name).map_or(&[], |table| match op {
                DatabaseRequestType::Create => table.create_permissions(),
                DatabaseRequestType::Read => table.read_permissions(),
                DatabaseRequestType::Update => table.update_permissions(),
                DatabaseRequestType::Delete => table.delete_permissions(),
            }),
        }
    }

    /// The wildcard `op` accepts as well
    /// (`HeldPermissionsUtil.getModelWildcard`): its
    /// `*AllOperationalResources` permission on an operational resource.
    pub fn wildcard(self, op: DatabaseRequestType) -> Option<&'static str> {
        match self {
            Self::Table(name) => {
                find_table(name).and_then(|table| operational_wildcard_for(table, op))
            }
            Self::Analytics(name) => find_ch_table(name)
                .filter(|table| table.is_operational_resource)
                .and_then(|_| {
                    OPERATIONAL_RESOURCE_WILDCARDS
                        .iter()
                        .find(|&&(_, kind)| kind == op)
                        .map(|&(wildcard, _)| wildcard)
                }),
        }
    }
}

/// The permissions a check accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permissions {
    /// A list the route names itself.
    Listed(&'static [&'static str]),
    /// A model's own list for an operation.
    Of(Model, DatabaseRequestType),
}

impl Permissions {
    /// The list.
    pub fn list(self) -> &'static [&'static str] {
        match self {
            Self::Listed(list) => list,
            Self::Of(model, op) => model.permissions(op),
        }
    }
}

/// What a check asks the caller to hold, with `CallerPermission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holding {
    /// `holdsModelPermission` of the model's read: its read list, and on an
    /// operational resource its wildcard too.
    ModelRead(Model),
    /// `holdsAnyOf` of the list.
    AnyOf(Permissions),
    /// `holdsAnyOf` of the list across the whole project
    /// (`projectWideOnly`, `labelledBlocksRefuse`): grants held to labels or
    /// owned records do not count, and blocks held to labels refuse too.
    AcrossProject(Permissions),
}

/// What a Node route asks of its caller before its work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// `UserMiddleware.requireUserAuthentication`, ahead of the handler: a
    /// request with no credential is refused 401, sent as `{ message }`.
    SignedIn,
    /// `CommonAPI.assertCredentialsPresent`.
    Credentials,
    /// `CommonAPI.assertTenantScoped`.
    TenantScoped,
    /// A telemetry route's own `if (!props.tenantId)`.
    ProjectInRequest,
    /// `CommonAPI.assertAuthenticatedProjectMember`: a person of the project.
    Member,
    /// `CommonAPI.assertAuthenticatedProjectPrincipal`: a person of the
    /// project, or its API key.
    Principal,
    /// [`Self::Member`], and its API key is told in the route's words that this takes a person.
    Person(&'static str),
    /// `DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite`.
    CanWrite,
    /// `CommonAPI.assertPermittedInProject`, in the route's words.
    Permitted(Permissions, &'static str),
    /// `CommonAPI.assertCanReadTable` of a PostgreSQL model, in the route's
    /// words.
    CanRead(&'static str, &'static str),
    /// `CommonAPI.assertCanCreateTable` of a PostgreSQL model, in the
    /// route's words.
    CanCreate(&'static str, &'static str),
    /// `CanCreate`, asked unless the request's body sets its first field to
    /// `false` (`if (body[field] !== false)`).
    CanCreateUnlessOff(&'static str, &'static str, &'static str),
    /// A permission asked of all but root and master admins, refused 422 in
    /// the route's words.
    Holds(Holding, &'static str),
    /// `CallerPermission.holdsAnyOf` of the list, refused 400 in the route's
    /// words unless the caller is a master admin.
    HoldsAnyOf(&'static [&'static str], &'static str),
    /// A route that reads one project at a time, refusing a request across
    /// projects in its words.
    OneProjectAtATime(&'static str),
    /// The read of a PostgreSQL model's records the route makes with the
    /// caller's props: its refusal of a caller who may not make it.
    Reads(&'static TableRead),
    /// `ServerProductRoutes.refuseWhileOff(product)`: refused 403
    /// (`ProductSwitchedOffException`) while `product` is switched off.
    ProductOn(ProductKey),
    /// `ServerProductRoutes.refuseWhileRecordTableIsOff(ProductsOfRequest.ruleTable)`:
    /// refuses while every product served by the path's `ruleType` table is off.
    RuleTableProductOn,
    /// `ServerProductRoutes.refuseWhileOffFor(ProductsOfRequest.dataSecurityAction)`:
    /// refuses while Data Security (or Code, for AI code-fix actions) is off.
    DataSecurityActionProducts,
    /// `ServerProductRoutes.refuseWhileOffFor(ProductsOfRequest.workspaceChannelRecord)`:
    /// refuses while the product of the path's `recordType` is off - none
    /// for a record type it does not know.
    WorkspaceChannelRecordProductOn,
    /// `BillingPermissions.checkFeatureIsOnPlan` / `TestSendAccess`: refuses with
    /// HTTP 402 (`PaymentRequiredException`) when billing is enabled and the
    /// project's plan is unpaid or below the required tier, or HTTP 422 when
    /// the plan cannot be confirmed.
    OnPlan(PlanType),
    /// `RuleRun.ts` + `RuleRunPermission.assertCanRun`: validates `ruleType`
    /// (`400 "This rule type cannot be run."`) and enforces per-rule-type
    /// project-wide permissions on the rule, target resource, and owner joins.
    RuleRunPermission,
}

/// A read of a PostgreSQL model's records that a route makes with the
/// caller's props, of the project the request names
/// (`ModelPermission.checkReadQueryPermission`, which `findBy` asks), and
/// what Node's refusals of it call the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableRead {
    /// The model's table (`@TableMetadata`'s `tableName`).
    pub table: &'static str,
    /// The columns the read selects.
    pub columns: &'static [&'static str],
    /// One record, as a refusal names it (`singularName`).
    pub singular_name: &'static str,
    /// The records, as the middle of a sentence names them
    /// (`PermissionRefusalUtil.getRecordsInSentence`).
    pub records: &'static str,
    /// Who may read them, in the order and with the titles the Node model
    /// declares them (`@TableAccessControl`'s `read`), repeats included.
    pub permissions: &'static [TitledPermission],
}

impl TableRead {
    /// The names of [`Self::permissions`].
    pub fn names(&self) -> Vec<&'static str> {
        self.permissions.iter().map(|&(name, _)| name).collect()
    }
}

/// What a check is asked of: the caller, as Node's middleware reads them,
/// and the request's body.
#[derive(Clone, Copy)]
struct Asked<'a> {
    props: &'a InteractionProps,
    body: &'a Value,
}

/// Why a check refused: by the middleware ahead of the handler, in its own
/// envelope, or by the handler, in the route's.
enum Refusal {
    Middleware(PlatformError),
    Route(ExceptionCode, String),
}

fn not_authorized(message: &str) -> Refusal {
    Refusal::Route(ExceptionCode::NotAuthorizedException, message.to_string())
}

fn bad_data(message: &str) -> Refusal {
    Refusal::Route(ExceptionCode::BadDataException, message.to_string())
}

/// `DatabaseCommonInteractionPropsUtil.assertCredentialsPresent`: no
/// person, and no principal without one (an API key, a workflow, a master
/// admin), is an anonymous caller.
fn credentials_present(props: &InteractionProps) -> Result<(), Refusal> {
    let is_principal = matches!(
        props.user_type,
        UserType::Api | UserType::Workflow | UserType::MasterAdmin
    );
    if props.user_id.is_none() && !is_principal {
        return Err(Refusal::Route(
            ExceptionCode::NotAuthenticatedException,
            AUTHENTICATION_REQUIRED.to_string(),
        ));
    }
    Ok(())
}

/// The project the request names, or the route's refusal without one.
fn project<'a>(props: &'a InteractionProps, message: &str) -> Result<&'a str, Refusal> {
    props.tenant_id.as_deref().ok_or_else(|| bad_data(message))
}

/// What the caller holds in the project the request names
/// (`CallerPermission.getHeld`).
fn held_by(props: &InteractionProps) -> HeldPermissions {
    RbacEngine::held_permissions_for(props, props.tenant_id.as_deref())
}

/// Whether a block refuses `permission` (`getRefusingBlocks`): one with no
/// labels, and across the project one held to labels too.
fn is_blocked(held: &HeldPermissions, permission: &str, across_project: bool) -> bool {
    held.blocked.contains(permission)
        || (across_project && held.blocked_for_some_labels.contains(permission))
}

/// `HeldPermissionsUtil.isGrantedAny`: an allow row for one of `accepted`,
/// or for `wildcard` unless it is blocked itself. Across the project, only
/// grants that reach the whole project count.
fn is_granted_any(
    held: &HeldPermissions,
    accepted: &[&str],
    wildcard: Option<&str>,
    across_project: bool,
) -> bool {
    let grants = if across_project {
        &held.allowed_project_wide
    } else {
        &held.allowed
    };
    !accepted.is_empty()
        && (accepted
            .iter()
            .any(|&permission| grants.contains(permission))
            || wildcard.is_some_and(|wildcard| {
                grants.contains(wildcard) && !is_blocked(held, wildcard, across_project)
            }))
}

/// `HeldPermissionsUtil.holdsAnyOf`: granted one of `accepted` (or the
/// wildcard), and blocked from none of them.
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    accepted: &[&str],
    wildcard: Option<&str>,
    across_project: bool,
) -> bool {
    let held = held_by(props);
    !accepted
        .iter()
        .any(|&permission| is_blocked(&held, permission, across_project))
        && is_granted_any(&held, accepted, wildcard, across_project)
}

/// `CallerPermission.holdsAnyOf` of `accepted`, for a route that answers what its caller may do.
pub(crate) fn caller_holds_any(props: &InteractionProps, accepted: &[&str]) -> bool {
    holds_any_of(props, accepted, None, false)
}

impl Holding {
    /// Whether `props`' caller holds it.
    fn is_held(self, props: &InteractionProps) -> bool {
        match self {
            Self::ModelRead(model) => holds_any_of(
                props,
                model.permissions(DatabaseRequestType::Read),
                model.wildcard(DatabaseRequestType::Read),
                false,
            ),
            Self::AnyOf(permissions) => holds_any_of(props, permissions.list(), None, false),
            Self::AcrossProject(permissions) => holds_any_of(props, permissions.list(), None, true),
        }
    }
}

/// `CommonAPI.assertCanOperateOnTable`: an allow row for one of the model's
/// permissions for `op` (its wildcard included), then no block with no
/// labels on any of them (`TablePermission.checkTableLevelBlockPermissions`),
/// which is refused naming the first such block the caller holds and its
/// team.
fn can_operate(
    props: &InteractionProps,
    table_name: &'static str,
    op: DatabaseRequestType,
    message: &str,
) -> Result<(), Refusal> {
    credentials_present(props)?;
    if props.is_master_admin {
        return Ok(());
    }
    let model = Model::Table(table_name);
    let accepted = model.permissions(op);
    let held = held_by(props);
    if !is_granted_any(&held, accepted, model.wildcard(op), false) {
        return Err(not_authorized(message));
    }
    let block = held.rows.iter().find(|row| {
        row.is_block_row() && !row.has_labels() && accepted.contains(&row.permission.as_str())
    });
    let Some(row) = block else {
        return Ok(());
    };
    let singular_name = find_table(table_name).map_or(table_name, |table| table.singular_name);
    let teams: Vec<&str> = row.team_name.as_deref().into_iter().collect();
    Err(not_authorized(&format!(
        "You are not authorized to {} {singular_name} because {}.",
        op.verb(),
        block_refusal_clause(permission_title(&row.permission), &teams)
    )))
}

/// A route that reads one project at a time: a request across projects is
/// refused, in the route's words.
fn one_project_at_a_time(props: &InteractionProps, message: &str) -> Result<(), Refusal> {
    if props.is_multi_tenant_request {
        return Err(bad_data(message));
    }
    Ok(())
}

/// A refusal the generic engine words, answered as Node answers its own.
fn engine_refusal(err: DbError) -> Refusal {
    Refusal::Route(err.exception_code(), err.to_string())
}

/// The refusal of `read`, made with `props`. Root and master admins are
/// refused nothing. Node's first refusals are asked here, in its words: of
/// no one, `PublicPermission.checkIfUserIsLoggedIn`'s; of a caller granted
/// none of the model's read permissions (nor its wildcard),
/// `TablePermission.checkTableLevelPermissions`'
/// (`PermissionRefusalUtil.getMissingPermissionRefusal`). What the read asks
/// after them - of the query's columns, of blocks, of the columns selected -
/// the generic engine asks, in its own words.
fn reads(props: &InteractionProps, read: &TableRead) -> Result<(), Refusal> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if credentials_present(props).is_err() {
        return Err(Refusal::Route(
            ExceptionCode::NotAuthenticatedException,
            format!(
                "Authenticated user or a valid API key is needed to read record of {}.",
                read.singular_name
            ),
        ));
    }
    let op = DatabaseRequestType::Read;
    let wildcard = Model::Table(read.table).wildcard(op);
    if !is_granted_any(&held_by(props), &read.names(), wildcard, false) {
        return Err(not_authorized(&missing_permission_refusal(
            op.verb(),
            read.records,
            read.permissions,
            None,
        )));
    }
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(props.tenant_id.clone().unwrap_or_default()),
    );
    let select: Map<String, Value> = read
        .columns
        .iter()
        .map(|&column| (column.to_string(), Value::Bool(true)))
        .collect();
    find_table(read.table).map_or(Ok(()), |table| {
        RbacEngine::new()
            .check_query_permissions(
                table,
                &query,
                Some(&select).filter(|select| !select.is_empty()),
                None,
                props,
                op,
                None,
            )
            .map(|_| ())
            .map_err(engine_refusal)
    })
}

impl Check {
    /// Asks the check of the caller and request `asked` describes.
    fn ask(self, asked: Asked<'_>) -> Result<(), Refusal> {
        let props = asked.props;
        match self {
            Self::SignedIn => {
                if props.user_type == UserType::Public {
                    return Err(Refusal::Middleware(PlatformError::Refused {
                        code: ExceptionCode::NotAuthenticatedException,
                        message: AUTHENTICATION_REQUIRED.to_string(),
                    }));
                }
                Ok(())
            }
            Self::Credentials => credentials_present(props),
            Self::TenantScoped => {
                credentials_present(props)?;
                project(props, PROJECT_ID_REQUIRED_IN_HEADER).map(|_| ())
            }
            Self::ProjectInRequest => project(props, PROJECT_NOT_FOUND_IN_REQUEST).map(|_| ()),
            Self::Member | Self::Principal | Self::Person(_) => {
                credentials_present(props)?;
                let project = project(props, PROJECT_ID_REQUIRED)?;
                let is_key = props.user_type == UserType::Api;
                let may_be_key = is_key && self != Self::Member;
                if (props.user_id.is_none() && !may_be_key)
                    || props.tenant_access(project).is_none()
                {
                    return Err(not_authorized(NOT_AUTHORIZED_FOR_PROJECT));
                }
                match self {
                    Self::Person(takes_a_person) if is_key => Err(not_authorized(takes_a_person)),
                    _ => Ok(()),
                }
            }
            Self::CanWrite => {
                if props.is_read_only_credential && !props.is_root {
                    return Err(not_authorized(READ_ONLY_CREDENTIAL));
                }
                Ok(())
            }
            Self::Permitted(permissions, message) => {
                credentials_present(props)?;
                if !props.is_master_admin && !holds_any_of(props, permissions.list(), None, false) {
                    return Err(not_authorized(message));
                }
                Ok(())
            }
            Self::CanRead(table_name, message) => {
                can_operate(props, table_name, DatabaseRequestType::Read, message)
            }
            Self::CanCreate(table_name, message) => {
                Self::CanWrite.ask(asked)?;
                can_operate(props, table_name, DatabaseRequestType::Create, message)
            }
            Self::CanCreateUnlessOff(field, table_name, message) => {
                if asked.body.get(field) == Some(&Value::Bool(false)) {
                    return Ok(());
                }
                Self::CanCreate(table_name, message).ask(asked)
            }
            Self::Holds(holding, message) => {
                if !props.is_root && !props.is_master_admin && !holding.is_held(props) {
                    return Err(not_authorized(message));
                }
                Ok(())
            }
            Self::HoldsAnyOf(accepted, message) => {
                if !holds_any_of(props, accepted, None, false) && !props.is_master_admin {
                    return Err(bad_data(message));
                }
                Ok(())
            }
            Self::OneProjectAtATime(message) => one_project_at_a_time(props, message),
            Self::Reads(read) => reads(props, read),
            // Checks requiring live state or path parameters run in `ask_with_state`.
            Self::ProductOn(_)
            | Self::RuleTableProductOn
            | Self::DataSecurityActionProducts
            | Self::WorkspaceChannelRecordProductOn
            | Self::OnPlan(_)
            | Self::RuleRunPermission => Ok(()),
        }
    }

    /// Asks the check with live server state (supporting async server product switches,
    /// project plan gates, and per-rule-type `RuleRunPermission`).
    async fn ask_with_state(
        self,
        asked: Asked<'_>,
        state: &PlatformDomainState,
        params: &HashMap<String, String>,
    ) -> Result<(), Refusal> {
        match self {
            Self::ProductOn(product) => state
                .assert_product_is_on(product)
                .await
                .map_err(Refusal::Middleware),
            Self::RuleTableProductOn => {
                let table = params.get("ruleType").map_or("", |s| s.trim());
                state
                    .assert_record_table_is_on(table)
                    .await
                    .map_err(Refusal::Middleware)
            }
            Self::DataSecurityActionProducts => {
                let action = asked
                    .body
                    .get("action")
                    .and_then(Value::as_str)
                    .map_or("", str::trim);
                for product in data_security_action_products(action) {
                    state
                        .assert_product_is_on(*product)
                        .await
                        .map_err(Refusal::Middleware)?;
                }
                Ok(())
            }
            Self::WorkspaceChannelRecordProductOn => {
                let record_type = params.get("recordType").map_or("", |s| s.trim());
                match ChannelRecordType::parse(record_type) {
                    Some(record_type) => state
                        .assert_product_is_on(record_type.product())
                        .await
                        .map_err(Refusal::Middleware),
                    None => Ok(()),
                }
            }
            Self::OnPlan(required) => {
                check_feature_is_on_plan(&state.config, asked.props, required)
                    .map_err(|(code, message)| Refusal::Route(code, message))
            }
            Self::RuleRunPermission => {
                let rule_type = params.get("ruleType").map_or("", |s| s.trim());
                assert_can_run_rule(rule_type, asked.props)
                    .map_err(|(code, message)| Refusal::Route(code, message))
            }
            other => other.ask(asked),
        }
    }
}

/// Products required by `ProductsOfRequest.dataSecurityAction`: every recognized
/// outside-chat Data Security action requires `DataSecurity`, and
/// `fix_data_security_issue_with_ai` also requires `Code`. Unknown or empty actions
/// require none so the runner refuses them as unknown (HTTP 400) rather than product-off.
pub(crate) fn data_security_action_products(action: &str) -> &'static [ProductKey] {
    match action {
        crate::data_security::actions::FIX_DATA_SECURITY_ISSUE_WITH_AI => {
            &[ProductKey::DataSecurity, ProductKey::Code]
        }
        name if crate::data_security::actions::DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT
            .contains(&name) =>
        {
            &[ProductKey::DataSecurity]
        }
        _ => &[],
    }
}

/// Truthful error returned when a route is invoked on a server built without the backing store
/// (such as PostgreSQL or its hooked service) required to serve it.
pub const STORE_UNAVAILABLE: &str =
    "This server is not configured with the backing store required for this operation.";

/// Truthful error returned when an AI-backed route is invoked on a server built without
/// OneUptime AI configured.
pub const AI_UNAVAILABLE: &str = "OneUptime AI is not configured on this server.";

/// Caller authentication, tenant membership, product-switch, plan, and RBAC checks enforced at
/// the start of a platform route.
#[derive(Debug, Clone, Copy)]
pub struct CallerGuard {
    /// What the route asks of its caller first, in order.
    pub checks: &'static [Check],
    /// Truthful message returned if the server lacks the backing store or service required by
    /// the route.
    pub unavailable: &'static str,
    /// How the route formats refusals.
    pub envelope: Envelope,
}

impl CallerGuard {
    /// A guard whose refusals match Node's Express error handler (`{ error }`), defaulting its
    /// missing-store fallback to [`STORE_UNAVAILABLE`].
    pub const fn thrown(checks: &'static [Check]) -> Self {
        Self {
            checks,
            unavailable: STORE_UNAVAILABLE,
            envelope: Envelope::Thrown,
        }
    }

    /// A guard whose refusals match Node's Express error handler (`{ error }`), with an explicit
    /// unavailable message (for example [`AI_UNAVAILABLE`]).
    pub const fn thrown_with_message(checks: &'static [Check], unavailable: &'static str) -> Self {
        Self {
            checks,
            unavailable,
            envelope: Envelope::Thrown,
        }
    }

    /// A guard for routes that send their own refusals (`{ message }`), defaulting its
    /// missing-store fallback to [`STORE_UNAVAILABLE`].
    pub const fn sent(checks: &'static [Check]) -> Self {
        Self {
            checks,
            unavailable: STORE_UNAVAILABLE,
            envelope: Envelope::Sent,
        }
    }

    /// The route's response when the caller passed its checks, but the required backing store or
    /// service is not configured on this server.
    pub fn unavailable_response(&self) -> Response {
        self.unavailable_response_with(self.unavailable)
    }

    /// Same as [`Self::unavailable_response`], using an explicit message (for example
    /// [`AI_UNAVAILABLE`] when PostgreSQL is configured and only OneUptime AI is absent).
    pub fn unavailable_response_with(&self, message: &str) -> Response {
        self.envelope
            .answer(ExceptionCode::BadDataException, message)
    }

    /// The first of Node's refusals the caller meets (without live state). A
    /// route that asks nothing of its caller does not read the caller at all,
    /// as Node's routes that have no user middleware do not.
    pub(crate) fn refuse_caller(&self, headers: &RequestHeaders, body: &Value) -> Option<Response> {
        if self.checks.is_empty() {
            return None;
        }
        let props = match headers.props() {
            Ok(props) => props,
            Err(refused) => return Some(refused.into_response()),
        };
        let asked = Asked { props, body };
        let refusal = self
            .checks
            .iter()
            .find_map(|check| check.ask(asked).err())?;
        Some(match refusal {
            Refusal::Middleware(refused) => refused.into_response(),
            Refusal::Route(code, message) => self.envelope.answer(code, &message),
        })
    }

    /// The first of Node's refusals the caller or server product switch meets.
    pub(crate) async fn refuse_caller_with_state(
        &self,
        state: &PlatformDomainState,
        headers: &RequestHeaders,
        params: &HashMap<String, String>,
        body: &Value,
    ) -> Option<Response> {
        if self.checks.is_empty() {
            return None;
        }
        let props = match headers.props() {
            Ok(props) => props,
            Err(refused) => return Some(refused.into_response()),
        };
        let asked = Asked { props, body };
        for check in self.checks {
            if let Err(refusal) = check.ask_with_state(asked, state, params).await {
                return Some(match refusal {
                    Refusal::Middleware(refused) => refused.into_response(),
                    Refusal::Route(code, message) => self.envelope.answer(code, &message),
                });
            }
        }
        None
    }
}

/// The first of Node's refusals of `checks` that the caller, or a server
/// product switch, meets, answered in `envelope`: what a route asks before
/// its work, using the same checks as [`CallerGuard`].
pub(crate) async fn first_refusal(
    checks: &'static [Check],
    envelope: Envelope,
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    params: &HashMap<String, String>,
    body: &Value,
) -> Option<Response> {
    CallerGuard {
        checks,
        unavailable: STORE_UNAVAILABLE,
        envelope,
    }
    .refuse_caller_with_state(state, headers, params, body)
    .await
}

/// Node's answer to a path no route of it serves (`addDefaultRoutes`).
pub(crate) fn page_not_found(uri: &OriginalUri) -> Response {
    PlatformError::Refused {
        code: ExceptionCode::NotFoundException,
        message: format!("Page not found - {}", uri.0),
    }
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model accepts, for each operation, the list the schema gives it.
    #[test]
    fn a_model_accepts_the_schemas_list_for_each_operation() -> Result<(), &'static str> {
        let span = find_ch_table("SpanItemV3").ok_or("SpanItemV3")?;
        let service = find_table("Service").ok_or("Service")?;
        for (op, analytics) in [
            (DatabaseRequestType::Create, span.create_permissions()),
            (DatabaseRequestType::Read, span.read_permissions()),
            (DatabaseRequestType::Update, span.update_permissions()),
            (DatabaseRequestType::Delete, span.delete_permissions()),
        ] {
            assert_eq!(Model::Analytics("SpanItemV3").permissions(op), analytics);
            assert_eq!(
                Model::Table("Service").permissions(op),
                RbacEngine::table_permissions(service, op)
            );
        }
        Ok(())
    }

    /// Each constructor answers in the envelope it is named for and defaults to the truthful
    /// store-unavailable message rather than a stale migration string.
    #[test]
    fn each_constructor_answers_in_its_envelope() {
        let thrown = CallerGuard::thrown(&[]);
        assert_eq!(thrown.envelope, Envelope::Thrown);
        assert_eq!(thrown.unavailable, STORE_UNAVAILABLE);
        assert!(!thrown.unavailable.contains("not served"));

        let ai = CallerGuard::thrown_with_message(&[], AI_UNAVAILABLE);
        assert_eq!(ai.envelope, Envelope::Thrown);
        assert_eq!(ai.unavailable, AI_UNAVAILABLE);
        assert!(!ai.unavailable.contains("not served"));

        let sent = CallerGuard::sent(&[]);
        assert_eq!(sent.envelope, Envelope::Sent);
        assert_eq!(sent.unavailable, STORE_UNAVAILABLE);
    }

    /// A request across projects is refused in the route's words, and one
    /// in a project is let through. The caller layer refuses a request that
    /// names a project and asks across projects before any route runs, so
    /// no request reaches this check past `TenantScoped`; it is asked here
    /// of props that say both, as Node's routes still ask it.
    #[test]
    fn a_request_across_projects_is_read_one_project_at_a_time() {
        let mut props = InteractionProps::public();
        props.tenant_id = Some("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11".to_string());
        let body = Value::Null;
        let check = Check::OneProjectAtATime("One project at a time.");
        assert!(check
            .ask(Asked {
                props: &props,
                body: &body,
            })
            .is_ok());
        props.is_multi_tenant_request = true;
        let refused = check.ask(Asked {
            props: &props,
            body: &body,
        });
        assert!(matches!(
            refused,
            Err(Refusal::Route(ExceptionCode::BadDataException, message))
                if message == "One project at a time."
        ));
    }
}
