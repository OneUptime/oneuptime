//! The closed-loop tools of Node's MCP server (`ClosedLoopTools`) that this server runs (#14465):
//! `record_deployment`, which records a deployment or another change as a change event of the
//! caller's project - the marker deploy regressions and incidents are lined up against.
//!
//! As in Node, a tool runs as its caller - a project's API key, or a client signed in to a
//! project with read and write access - and in that project alone: never as the Master API Key,
//! never across projects, never blocked (`resolveClosedLoopContext`,
//! `assertScopedClosedLoopContext`). The service a change is of is looked up through `PgService`
//! with the caller's permissions (`ServiceService.findOneBy`), and the change event is created
//! through the change events' API route as the caller (`ChangeEventService.create`), so what a
//! caller may record, and of which services, is decided where the API's own creates are. A
//! refusal carries the status code Node gave it (`OneUptimeApiError`); one met on the way - a
//! permission the caller lacks, a route that refused - is told as Node's `mapErrorToApiError`
//! told it: its words redacted, a refused permission a 403.
//!
//! The arguments reach a tool as this server parses them: with their keys in sorted order. So the
//! 50 attributes kept of more are the first 50 in that order, where Node kept the first 50 sent;
//! and `Unexpected argument(s)` names what it refuses in that order.

use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderName, HeaderValue};
use ou_ai::{RedactionOptions, ToolResultSerializer};
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver, ResolvedApiKey};
use ou_db_ch::change_events::{
    change_event_attr, DEFAULT_CHANGE_EVENT_TYPE, MAX_CHANGE_EVENT_AGE_IN_DAYS,
    MAX_CHANGE_EVENT_ATTRIBUTES, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
    MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES, MAX_CHANGE_EVENT_TITLE_LENGTH,
    MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH, MAX_CHANGE_EVENT_TYPE_LENGTH,
    RESERVED_CHANGE_ATTRIBUTE_PREFIX,
};
use ou_db_ch::format_clickhouse_datetime64;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::utf16_slice;
use ou_sandbox::js::value::number_to_js_string;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::api_client::McpApiClient;
use crate::catalog::{
    is_js_whitespace, not_run_message, McpOperation, McpToolAccess, McpToolDescriptor,
    McpToolFailure, ToolAnnotations, ToolExecutionContext,
};
use crate::telemetry_tools::credential_headers;

/// `record_deployment`: records a deployment or change marker (`handleRecordDeployment`).
pub const RECORD_DEPLOYMENT_TOOL_NAME: &str = "record_deployment";

/// The kinds of change `record_deployment` records (`ALLOWED_RECORD_CHANGE_EVENT_TYPES`).
pub const RECORD_CHANGE_EVENT_TYPES: [&str; 6] = [
    "deployment",
    "config-change",
    "scaling",
    "rollback",
    "feature-flag",
    "custom",
];

/// What a read-only connection is told of a tool that makes changes (`resolveClosedLoopContext`).
pub const READ_ONLY_CONNECTION_REFUSAL: &str = "This connection was authorized as read-only, and this tool makes changes. The user must authorize read and write access to use it.";

/// The arguments `record_deployment` takes: its input schema's properties (`assertAllowedKeys`).
const RECORD_DEPLOYMENT_ARGUMENTS: [&str; 14] = [
    "title",
    "eventType",
    "serviceId",
    "serviceName",
    "version",
    "previousVersion",
    "commitSha",
    "branch",
    "repositoryUrl",
    "pullRequest",
    "environment",
    "description",
    "time",
    "attributes",
];

/// The change events' table: its API route is where a recorded change is created.
const CHANGE_EVENT_TABLE: &str = "ChangeEventV1";

/// The `primaryEntityType` of a change of a service (`ServiceType.OpenTelemetry`).
const SERVICE_ENTITY_TYPE: &str = "OpenTelemetry";

/// What a change recorded through a tool says it came from (`ChangeEventSource.Api`).
const API_SOURCE: &str = "api";

/// The attribute a change names the service it is of with, when no service of the project is
/// that one (`service.name`).
const SERVICE_NAME_ATTRIBUTE: &str = "service.name";

/// The top-level fields a change event's attributes are filled from when they do not say
/// (`CHANGE_EVENT_TOP_LEVEL_FIELDS`): the first of a row's fields that has a value.
const TOP_LEVEL_FIELDS: [(&[&str], &str); 7] = [
    (&["version"], change_event_attr::SERVICE_VERSION),
    (&["previousVersion"], change_event_attr::PREVIOUS_VERSION),
    (
        &["commit", "commitSha", "sha"],
        change_event_attr::COMMIT_SHA,
    ),
    (
        &["repository", "repositoryUrl"],
        change_event_attr::REPOSITORY_URL,
    ),
    (&["branch"], change_event_attr::BRANCH),
    (&["pullRequest"], change_event_attr::PULL_REQUEST),
    (&["environment"], change_event_attr::ENVIRONMENT),
];

/// Milliseconds in a day and in a minute.
const MS_PER_DAY: f64 = 86_400_000.0;
const MS_PER_MINUTE: f64 = 60_000.0;

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Whether `name` is a closed-loop tool this server runs.
pub fn is_closed_loop_tool(name: &str) -> bool {
    name == RECORD_DEPLOYMENT_TOOL_NAME
}

/// The closed-loop tools this server offers, as Node's `CLOSED_LOOP_TOOL_SPECS` describe them.
pub fn closed_loop_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![McpToolDescriptor {
        name: RECORD_DEPLOYMENT_TOOL_NAME.to_owned(),
        description: "Record a deployment or change event marker in OneUptime for deploy regression and incident correlation.".to_owned(),
        input_schema: record_deployment_input_schema(),
        // `writeToolAnnotations({ openWorld: false })`.
        annotations: ToolAnnotations {
            title: "Record Deployment".to_owned(),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: false,
        },
        access: McpToolAccess::Write,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }]
}

fn record_deployment_input_schema() -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "maxLength": MAX_CHANGE_EVENT_TITLE_LENGTH,
                "description": "Change title (defaults from version).",
            },
            "eventType": { "type": "string", "enum": RECORD_CHANGE_EVENT_TYPES },
            "serviceId": text("Service UUID."),
            "serviceName": text("Service name."),
            "version": text("Deployed version."),
            "previousVersion": text("Previous version."),
            "commitSha": text("Git commit SHA."),
            "branch": text("Git branch."),
            "repositoryUrl": text("Repository URL."),
            "pullRequest": text("PR number or URL."),
            "environment": text("Target environment."),
            "description": {
                "type": "string",
                "maxLength": MAX_CHANGE_EVENT_DESCRIPTION_LENGTH,
                "description": "Release notes or summary.",
            },
            "time": text("ISO 8601 time (default now)."),
            "attributes": {
                "type": "object",
                "description": "Extra tags (oneuptime.* ignored).",
                "additionalProperties": {
                    "anyOf": [{ "type": "string" }, { "type": "number" }, { "type": "boolean" }],
                },
            },
        },
        "additionalProperties": false,
    })
}

/// What the closed-loop tools run on.
#[derive(Clone, Copy)]
pub(crate) struct ClosedLoopTools<'a> {
    /// Where a tool reads records, as its caller.
    pub(crate) service: &'a PgService,
    /// Who the caller is.
    pub(crate) auth: Option<&'a dyn AuthResolver>,
    /// The server's routes, which a tool writes through as its caller.
    pub(crate) api: Option<&'a dyn McpApiClient>,
    /// The dashboard's address (`DashboardClientUrl`), which an answer links what it recorded to.
    pub(crate) dashboard_base_url: Option<&'a str>,
}

impl ClosedLoopTools<'_> {
    /// Runs the closed-loop tool `tool_name` (`executeClosedLoopTool`), or `None` when it is not
    /// one this server runs.
    pub(crate) async fn run(
        &self,
        tool_name: &str,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Option<Result<Value, McpToolFailure>> {
        if !is_closed_loop_tool(tool_name) {
            return None;
        }
        Some(self.record_deployment(ctx, arguments).await)
    }

    /// `record_deployment` (`handleRecordDeployment`).
    async fn record_deployment(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            RECORD_DEPLOYMENT_TOOL_NAME,
            &RECORD_DEPLOYMENT_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(api)) = (self.auth, self.api) else {
            return Err(McpToolFailure::from(not_run_message(
                RECORD_DEPLOYMENT_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx).await?;
        assert_scoped(&caller)?;

        // `ServerProducts.assertRecordTableIsOn(ChangeEvent)`: change events are of no product,
        // so no product switched off refuses one (`closed_loop_tools` tests hold that).
        let event_type = read_optional_enum(arguments, "eventType", &RECORD_CHANGE_EVENT_TYPES)?
            .unwrap_or(DEFAULT_CHANGE_EVENT_TYPE);
        let service_id = read_optional_uuid(arguments, "serviceId")?;
        let service_name_arg = read_optional_string(arguments, "serviceName")?;
        let parsed = parse_change_event_entry(event_type, arguments).ok_or_else(|| {
            refusal(
                400,
                "Provide a non-empty 'title' (or 'version' for a deployment event).",
            )
        })?;

        let service = match (&service_id, &service_name_arg) {
            (Some(id), _) => Some(
                find_service(self.service, &caller, "_id", &id.to_string())
                    .await?
                    .ok_or_else(|| {
                        redacted_refusal(
                            404,
                            "Service not found (or you do not have access to it).",
                        )
                    })?,
            ),
            (None, Some(name)) => find_service(self.service, &caller, "name", name).await?,
            (None, None) => None,
        };

        let now = js_date::time_clip(Utc::now().timestamp_millis() as f64);
        let mut event_time = parsed.time.unwrap_or(now);
        let mut attributes = parsed.attributes;
        attributes.insert(change_event_attr::SOURCE.to_owned(), json!(API_SOURCE));
        if let (None, Some(name)) = (&service, &service_name_arg) {
            let named = attributes
                .get(SERVICE_NAME_ATTRIBUTE)
                .and_then(Value::as_str)
                .is_some_and(|named| !named.is_empty());
            if !named {
                attributes.insert(SERVICE_NAME_ATTRIBUTE.to_owned(), json!(name));
            }
        }
        // A change from more than a year ago, or more than an hour ahead, is recorded as made
        // now, with the time it was sent with beside it.
        let age_in_days = ((now - event_time) / MS_PER_DAY).trunc();
        let future_skew_in_minutes = (event_time - now) / MS_PER_MINUTE;
        if age_in_days > MAX_CHANGE_EVENT_AGE_IN_DAYS as f64
            || future_skew_in_minutes > MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES as f64
        {
            if let Some(sent) = parsed.time {
                attributes.insert(
                    change_event_attr::ORIGINAL_TIME.to_owned(),
                    json!(js_date::display_string(sent)),
                );
            }
            event_time = now;
        }
        let mut attribute_keys: Vec<&String> = attributes.keys().collect();
        attribute_keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

        let id = Uuid::now_v7().to_string();
        let time = DateTime::<Utc>::from_timestamp_millis(event_time as i64)
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut data = Map::new();
        data.insert("_id".to_owned(), json!(id));
        data.insert("projectId".to_owned(), json!(caller.project_id));
        if let Some(service) = &service {
            data.insert("primaryEntityId".to_owned(), json!(service.id));
            data.insert("primaryEntityType".to_owned(), json!(SERVICE_ENTITY_TYPE));
        }
        data.insert("time".to_owned(), json!(format_clickhouse_datetime64(time)));
        data.insert("eventType".to_owned(), json!(parsed.event_type));
        data.insert("title".to_owned(), json!(parsed.title));
        data.insert("description".to_owned(), json!(parsed.description));
        data.insert("attributes".to_owned(), Value::Object(attributes.clone()));
        data.insert("attributeKeys".to_owned(), json!(attribute_keys));
        let created = create_change_event(api, &caller, data).await?;
        let change_event_id = created
            .get("_id")
            .and_then(|id| id.get("value").or(Some(id)))
            .and_then(Value::as_str)
            .map_or(id, str::to_owned);

        let title = ToolResultSerializer::redact_and_omit_embedded_data(
            &parsed.title,
            RedactionOptions::default(),
        );
        let sub_path = match &service {
            Some(service) => format!("service/{}", encode_uri_component(&service.id)),
            None => "metrics".to_owned(),
        };
        let mut citation = Map::new();
        citation.insert(
            "label".to_owned(),
            json!(format!("Recorded {}: {}", parsed.event_type, title.text)),
        );
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        let service_name = service
            .as_ref()
            .and_then(|service| service.name.clone())
            .filter(|name| !name.is_empty())
            .or(service_name_arg);
        Ok(json!({
            "success": true,
            "tool": RECORD_DEPLOYMENT_TOOL_NAME,
            "changeEventId": change_event_id,
            "eventType": parsed.event_type,
            "title": title.text,
            "time": js_date::iso_string(event_time),
            "serviceId": service.as_ref().map(|service| service.id.clone()),
            "serviceName": service_name,
            "serviceMatched": service.is_some(),
            "attributes": attributes,
            "redactionCount": title.redaction_count,
            "citation": citation,
        }))
    }
}

// ============================================================================
// The caller
// ============================================================================

/// Who a closed-loop tool runs as (`ClosedLoopToolContext`): the project, its permissions there
/// as OneUptime's routes take them, and the credential its writes are sent with.
struct ClosedLoopCaller {
    project_id: String,
    props: InteractionProps,
    headers: Vec<(String, String)>,
}

/// The caller of a tool that makes changes (`resolveClosedLoopContext`): a project's API key, or
/// a client signed in to a project with read and write access, neither of them blocked.
async fn resolve_caller(
    auth: &dyn AuthResolver,
    ctx: &ToolExecutionContext,
) -> Result<ClosedLoopCaller, McpToolFailure> {
    let no_credential = || {
        refusal(
            401,
            "API key or OAuth sign-in is required to run closed-loop MCP tools.",
        )
    };
    let headers = credential_headers(ctx).map_err(|_| no_credential())?;
    let project_id = if ctx.is_oauth {
        if !ctx.can_write {
            return Err(refusal(403, READ_ONLY_CONNECTION_REFUSAL));
        }
        let (Some(project_id), Some(user_id)) = (
            nonblank(ctx.project_id.as_deref()),
            nonblank(ctx.user_id.as_deref()),
        ) else {
            return Err(refusal(
                401,
                "The OAuth sign-in is missing project or user context.",
            ));
        };
        if auth
            .is_user_blocked(user_id)
            .await
            .map_err(caller_failure)?
        {
            return Err(refusal(401, "Your user account has been blocked."));
        }
        project_id.to_owned()
    } else {
        // A project's API key (`ApiKeyService.findApiKey`): the Master API Key is none, and a
        // key of a plan that has no API keys is refused with its 402 (`PlanCutoffCredentialAccess`).
        let invalid = || refusal(401, "Invalid API Key.");
        let key = ctx
            .api_key
            .as_deref()
            .map(js_trim)
            .and_then(parse_node_uuid)
            .ok_or_else(invalid)?;
        match auth.resolve_api_key(key).await.map_err(caller_failure)? {
            Some(ResolvedApiKey::Project {
                is_read_only: true, ..
            }) => return Err(refusal(403, READ_ONLY_CONNECTION_REFUSAL)),
            Some(ResolvedApiKey::Project { project_id, .. }) => project_id,
            _ => return Err(invalid()),
        }
    };
    let project_id = project_id.to_ascii_lowercase();
    let blocked = auth
        .get_project(&project_id)
        .await
        .map_err(caller_failure)?
        .is_some_and(|project| project.is_blocked);
    if blocked {
        return Err(refusal(403, "This project has been blocked."));
    }
    // The caller's permissions as the routes take them: its teams, its labels, its plan.
    let request = AuthRequestInput {
        headers: header_map(&headers).ok_or_else(no_credential)?,
        ..AuthRequestInput::default()
    };
    let props = authenticate_request(auth, &request)
        .await
        .map_err(caller_failure)?;
    Ok(ClosedLoopCaller {
        project_id,
        props,
        headers,
    })
}

/// `text` when it holds more than white space.
fn nonblank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// A closed-loop tool runs in one project, as no server admin and with write access
/// (`assertScopedClosedLoopContext`).
fn assert_scoped(caller: &ClosedLoopCaller) -> Result<(), McpToolFailure> {
    let props = &caller.props;
    if props.is_root || props.is_master_admin {
        return Err(refusal(
            403,
            "Closed-loop MCP tools cannot execute with root or master-admin privileges.",
        ));
    }
    if props.is_multi_tenant_request {
        return Err(refusal(
            403,
            "Closed-loop MCP tools must be scoped to a single project.",
        ));
    }
    let tenant = props.tenant_id.as_deref().map(str::to_ascii_lowercase);
    if caller.project_id.is_empty() || tenant.as_deref() != Some(caller.project_id.as_str()) {
        return Err(refusal(
            403,
            "Closed-loop MCP tools require a valid single-project tenant scope.",
        ));
    }
    if props.is_read_only_credential {
        return Err(refusal(
            403,
            "This connection was authorized as read-only, and this tool makes changes.",
        ));
    }
    Ok(())
}

/// The credential headers as a request carries them; none when one cannot be sent.
fn header_map(headers: &[(String, String)]) -> Option<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(
            HeaderName::from_bytes(name.as_bytes()).ok()?,
            HeaderValue::from_str(value).ok()?,
        );
    }
    Some(map)
}

/// What telling the caller apart failed with. A refusal keeps its status code - a plan that has
/// no API keys its 402 (`PlanCutoffCredentialAccess`), a former member its 401; a failure of
/// the database's has none, as Node told an error that was not the API's.
fn caller_failure(error: DbError) -> McpToolFailure {
    match error {
        DbError::Database(_) | DbError::ServiceUnavailable(_) | DbError::QueryTimeout(_) => {
            McpToolFailure::from(error.to_string())
        }
        refused => refusal(status_of(&refused), refused.to_string()),
    }
}

// ============================================================================
// Arguments (`assertAllowedKeys`, `readOptionalEnum`, `readOptionalUuid`, `readOptionalString`)
// ============================================================================

/// Refuses an argument the tool's input schema does not name.
fn assert_allowed_arguments(
    tool_name: &str,
    allowed: &[&str],
    arguments: &Map<String, Value>,
) -> Result<(), McpToolFailure> {
    let unknown: Vec<&str> = arguments
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(refusal(
        400,
        format!(
            "Unexpected argument(s) for '{tool_name}': {}.",
            unknown.join(", ")
        ),
    ))
}

/// One of `allowed`, matched without case or surrounding space; none for an absent, `null` or
/// empty argument.
fn read_optional_enum(
    arguments: &Map<String, Value>,
    key: &str,
    allowed: &[&'static str],
) -> Result<Option<&'static str>, McpToolFailure> {
    let raw = match arguments.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(raw)) if raw.is_empty() => return Ok(None),
        Some(Value::String(raw)) => raw,
        Some(_) => {
            return Err(refusal(
                400,
                format!("'{key}' must be one of: {}.", allowed.join(", ")),
            ))
        }
    };
    let wanted = js_trim(raw).to_lowercase();
    allowed
        .iter()
        .find(|candidate| candidate.to_lowercase() == wanted)
        .map(|candidate| Some(*candidate))
        .ok_or_else(|| {
            refusal(
                400,
                format!(
                    "Invalid '{key}': \"{raw}\". Expected one of: {}.",
                    allowed.join(", ")
                ),
            )
        })
}

/// A UUID; none for an absent, `null` or empty argument.
fn read_optional_uuid(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Option<Uuid>, McpToolFailure> {
    match arguments.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(raw)) if raw.is_empty() => Some(None),
        Some(Value::String(raw)) => parse_node_uuid(js_trim(raw)).map(Some),
        Some(_) => None,
    }
    .ok_or_else(|| {
        refusal(
            400,
            format!("'{key}' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\"."),
        )
    })
}

/// A string, trimmed; none for an absent or `null` argument, or one that is blank.
fn read_optional_string(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, McpToolFailure> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let trimmed = js_trim(raw);
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(refusal(400, format!("'{key}' must be a string."))),
    }
}

/// A UUID as `ObjectID.isValidUUID` takes one: hyphenated, of either case.
fn parse_node_uuid(text: &str) -> Option<Uuid> {
    let well_formed = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    well_formed.then(|| Uuid::parse_str(text).ok()).flatten()
}

// ============================================================================
// The change (`parseChangeEventIngestEntry`)
// ============================================================================

/// A change event as `parseChangeEventIngestEntry` reads one (`ParsedChangeEventEntry`).
#[derive(Debug, Clone, PartialEq)]
struct ParsedChange {
    /// When it happened, in milliseconds since 1970; none when it was not said, or not as a date.
    time: Option<f64>,
    event_type: String,
    title: String,
    description: String,
    attributes: Map<String, Value>,
}

/// The change `record_deployment`'s arguments describe, of `event_type`; none when it has no
/// title, nor a version to make a deployment's of.
fn parse_change_event_entry(
    event_type: &str,
    arguments: &Map<String, Value>,
) -> Option<ParsedChange> {
    let given = |key: &str| arguments.get(key).filter(|value| !value.is_null());
    let event_type = match js_trim(event_type) {
        "" => DEFAULT_CHANGE_EVENT_TYPE.to_owned(),
        trimmed => utf16_slice(&trimmed.to_lowercase(), 0, MAX_CHANGE_EVENT_TYPE_LENGTH),
    };

    let raw_title = given("title");
    let mut title = match raw_title {
        Some(Value::String(raw)) => utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_TITLE_LENGTH),
        _ => String::new(),
    };
    if title.is_empty() && raw_title.is_none() {
        let version = top_level_field(arguments, &["version"]);
        if !version.is_empty() && event_type == DEFAULT_CHANGE_EVENT_TYPE {
            title = utf16_slice(
                &format!("Deploy {version}"),
                0,
                MAX_CHANGE_EVENT_TITLE_LENGTH,
            );
        }
    }
    if title.is_empty() {
        return None;
    }

    let description = match arguments.get("description") {
        Some(Value::String(raw)) => {
            utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH)
        }
        _ => String::new(),
    };

    let mut attributes = Map::new();
    if let Some(Value::Object(raw)) = arguments.get("attributes") {
        for (key, value) in raw {
            let trimmed = js_trim(key);
            if trimmed.is_empty() || trimmed.starts_with(RESERVED_CHANGE_ATTRIBUTE_PREFIX) {
                continue;
            }
            if attributes.len() >= MAX_CHANGE_EVENT_ATTRIBUTES {
                break;
            }
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number_to_js_string(js_number(number)),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            attributes.insert(key.clone(), Value::String(text));
        }
    }
    for (fields, attribute) in TOP_LEVEL_FIELDS {
        if attributes.contains_key(attribute) {
            continue;
        }
        let value = top_level_field(arguments, fields);
        if !value.is_empty() {
            attributes.insert(attribute.to_owned(), Value::String(value));
        }
    }

    Some(ParsedChange {
        time: entry_time(given("time")),
        event_type,
        title,
        description,
        attributes,
    })
}

/// The first of `fields` with a value (`readTopLevelField`): a string that is not blank,
/// trimmed and cut at 1,000 characters, or a number as JavaScript writes it; empty for none.
fn top_level_field(arguments: &Map<String, Value>, fields: &[&str]) -> String {
    for field in fields {
        match arguments.get(*field) {
            Some(Value::String(raw)) if !js_trim(raw).is_empty() => {
                return utf16_slice(js_trim(raw), 0, MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH);
            }
            Some(Value::Number(number)) if js_number(number).is_finite() => {
                return number_to_js_string(js_number(number));
            }
            _ => {}
        }
    }
    String::new()
}

/// When a change happened (`parseEntryTime`): a number of seconds (below 10^12) or of
/// milliseconds since 1970, or a date as `new Date(text)` reads it; none for anything else, or a
/// date that is none.
fn entry_time(value: Option<&Value>) -> Option<f64> {
    let time = match value? {
        Value::Number(number) => {
            let number = js_number(number);
            if !number.is_finite() {
                return None;
            }
            js_date::time_clip(if number < 1e12 {
                number * 1000.0
            } else {
                number
            })
        }
        Value::String(text) if !js_trim(text).is_empty() => js_date::parse(text),
        _ => return None,
    };
    (!time.is_nan()).then_some(time)
}

/// A JSON number as JavaScript reads it: a double.
fn js_number(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

// ============================================================================
// The service, the write and the answer
// ============================================================================

/// A service of the caller's project.
struct FoundService {
    id: String,
    name: Option<String>,
}

/// The service of the caller's project whose `column` is `value`, as the caller may read it
/// (`ServiceService.findOneBy` with the caller's props); none when there is none it may.
async fn find_service(
    service: &PgService,
    caller: &ClosedLoopCaller,
    column: &str,
    value: &str,
) -> Result<Option<FoundService>, McpToolFailure> {
    let table = find_table("Service")
        .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
    let query = Map::from_iter([
        (column.to_owned(), json!(value)),
        ("projectId".to_owned(), json!(caller.project_id)),
    ]);
    let select = Map::from_iter([
        ("_id".to_owned(), json!(true)),
        ("name".to_owned(), json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &caller.props,
            false,
        )
        .await
        .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
    Ok(found.rows.into_iter().next().and_then(|row| {
        Some(FoundService {
            id: row.get("_id")?.as_str()?.to_owned(),
            name: row.get("name").and_then(Value::as_str).map(str::to_owned),
        })
    }))
}

/// Creates the change event `data` through the change events' route as the caller
/// (`ChangeEventService.create`), and answers with what it created.
async fn create_change_event(
    api: &dyn McpApiClient,
    caller: &ClosedLoopCaller,
    data: Map<String, Value>,
) -> Result<Value, McpToolFailure> {
    let crud_path = ou_schema_ir::find_ch_table(CHANGE_EVENT_TABLE)
        .and_then(|table| table.crud_api_path)
        .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
    let response = api
        .post_json(
            &format!("/api{crud_path}"),
            json!({ "data": data }),
            &caller.headers,
        )
        .await
        .map_err(|error| redacted_refusal(500, &error))?;
    if response.is_success() {
        return Ok(response.body);
    }
    // The route answers a refused permission with OneUptime's 422, which a closed-loop tool
    // tells as a 403 (`NotAuthorizedException`).
    let status = if response.status == 422 {
        403
    } else {
        response.status
    };
    Err(redacted_refusal(status, &response.error_message()))
}

/// A link to `sub_path` of the project's dashboard (`buildDashboardUrl`); none without a
/// dashboard address.
fn dashboard_url(base: Option<&str>, project_id: &str, sub_path: &str) -> Option<String> {
    let base = js_trim(base?).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    Some(format!(
        "{base}/{}/{}",
        encode_uri_component(project_id),
        sub_path.trim_start_matches('/')
    ))
}

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

// ============================================================================
// Refusals
// ============================================================================

/// A refusal with the status code Node gave it (`OneUptimeApiError`).
fn refusal(status: u16, message: impl Into<String>) -> McpToolFailure {
    McpToolFailure {
        message: message.into(),
        status_code: Some(status),
        details: None,
    }
}

/// A refusal met while running, as `mapErrorToApiError` tells one: its words redacted.
fn redacted_refusal(status: u16, message: &str) -> McpToolFailure {
    let message = if message.is_empty() {
        "Closed-loop tool execution failed."
    } else {
        message
    };
    refusal(
        status,
        ToolResultSerializer::redact_and_omit_embedded_data(message, RedactionOptions::default())
            .text,
    )
}

/// The status code `mapErrorToApiError` gives an error of the server's: a refused permission
/// 403, any other the code of its kind.
fn status_of(error: &DbError) -> u16 {
    match error {
        DbError::NotAuthorized(_) => 403,
        other => other.http_status(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn parsed(event_type: &str, value: Value) -> Option<ParsedChange> {
        parse_change_event_entry(event_type, &arguments(value))
    }

    #[test]
    fn the_schema_names_the_arguments_the_tool_takes() {
        let schema = record_deployment_input_schema();
        let mut named: Vec<&str> = schema["properties"]
            .as_object()
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default();
        named.sort_unstable();
        let mut taken = RECORD_DEPLOYMENT_ARGUMENTS.to_vec();
        taken.sort_unstable();
        assert_eq!(named, taken);
    }

    #[test]
    fn change_events_are_of_no_product() {
        // `ServerProducts.assertRecordTableIsOn(ChangeEvent)` never refuses: should change events
        // become a product's, record_deployment must hold its switch.
        assert!(ou_db_pg::server_products::products_of_record_table(CHANGE_EVENT_TABLE).is_empty());
    }

    #[test]
    fn a_deployment_is_titled_from_its_version() -> TestResult {
        let change = parsed("deployment", json!({ "version": " v1.4.2 " })).ok_or("parsed")?;
        assert_eq!(change.title, "Deploy v1.4.2");
        assert_eq!(change.attributes["service.version"], json!("v1.4.2"));
        // A version given as a number is written as JavaScript writes it.
        let change = parsed("deployment", json!({ "version": 3 })).ok_or("parsed")?;
        assert_eq!(change.title, "Deploy 3");
        // A title given as null is no title; one given blank is one, and refused.
        assert!(parsed("deployment", json!({ "title": null, "version": "v2" })).is_some());
        assert!(parsed("deployment", json!({ "title": "  ", "version": "v2" })).is_none());
        assert!(parsed("deployment", json!({ "title": 5, "version": "v2" })).is_none());
        // Only a deployment is titled from its version.
        assert!(parsed("rollback", json!({ "version": "v1" })).is_none());
        assert!(parsed("deployment", json!({})).is_none());
        Ok(())
    }

    #[test]
    fn attributes_are_strings_of_the_callers_keys_and_never_oneuptimes() -> TestResult {
        let change = parsed(
            "deployment",
            json!({
                "title": "Release",
                "commitSha": "abc1234",
                "attributes": {
                    "team": "payments",
                    "build": 812,
                    "ratio": 0.5,
                    "canary": true,
                    "nested": { "a": 1 },
                    "oneuptime.change.source": "spoofed",
                    " oneuptime.x": "spoofed",
                    "  ": "blank",
                    "vcs.ref.head.revision": "given",
                },
            }),
        )
        .ok_or("parsed")?;
        assert_eq!(
            Value::Object(change.attributes),
            json!({
                "team": "payments",
                "build": "812",
                "ratio": "0.5",
                "canary": "true",
                // The caller's own attribute wins over the field.
                "vcs.ref.head.revision": "given",
            })
        );
        Ok(())
    }

    #[test]
    fn at_most_fifty_attributes_are_kept() -> TestResult {
        let many: Map<String, Value> = (0..60).map(|n| (format!("key-{n:02}"), json!(n))).collect();
        let change = parsed(
            "deployment",
            json!({ "title": "Release", "environment": "prod", "attributes": many }),
        )
        .ok_or("parsed")?;
        // Fifty of the caller's, and the fields beside them.
        assert_eq!(change.attributes.len(), 51);
        assert!(change.attributes.contains_key("key-49"));
        assert!(!change.attributes.contains_key("key-50"));
        assert_eq!(
            change.attributes["deployment.environment.name"],
            json!("prod")
        );
        Ok(())
    }

    #[test]
    fn text_is_cut_where_javascript_cuts_it() -> TestResult {
        let long = format!("{}{}", "a".repeat(499), "\u{1F680}");
        let change = parsed("deployment", json!({ "title": long })).ok_or("parsed")?;
        // Half of the rocket's surrogate pair is cut off; what is left of it is no character.
        assert_eq!(change.title, format!("{}\u{FFFD}", "a".repeat(499)));
        let description = "d".repeat(6000);
        let change = parsed(
            "deployment",
            json!({ "title": "t", "description": format!("  {description}  ") }),
        )
        .ok_or("parsed")?;
        assert_eq!(change.description.len(), 5000);
        Ok(())
    }

    #[test]
    fn a_time_is_read_as_new_date_reads_it() {
        assert_eq!(
            entry_time(Some(&json!("2024-01-15T10:20:30.123Z"))),
            Some(1_705_314_030_123.0)
        );
        assert_eq!(
            entry_time(Some(&json!("2024-01-15"))),
            Some(1_705_276_800_000.0)
        );
        assert_eq!(
            entry_time(Some(&json!(1_705_314_030))),
            Some(1_705_314_030_000.0)
        );
        assert_eq!(
            entry_time(Some(&json!(1_705_314_030_123_i64))),
            Some(1_705_314_030_123.0)
        );
        assert_eq!(entry_time(Some(&json!("not a date"))), None);
        assert_eq!(entry_time(Some(&json!("   "))), None);
        assert_eq!(entry_time(Some(&json!(true))), None);
        assert_eq!(entry_time(None), None);
    }

    #[test]
    fn arguments_are_read_as_node_reads_them() -> TestResult {
        let args =
            arguments(json!({ "eventType": " ROLLBACK ", "serviceId": "", "serviceName": "  " }));
        let message = |failure: McpToolFailure| failure.message;
        assert_eq!(
            read_optional_enum(&args, "eventType", &RECORD_CHANGE_EVENT_TYPES).map_err(message)?,
            Some("rollback")
        );
        assert_eq!(
            read_optional_uuid(&args, "serviceId").map_err(message)?,
            None
        );
        assert_eq!(
            read_optional_string(&args, "serviceName").map_err(message)?,
            None
        );
        // A service's ID in another letter case is the same service's.
        let upper = arguments(json!({ "serviceId": " 550E8400-E29B-41D4-A716-446655440000 " }));
        assert_eq!(
            read_optional_uuid(&upper, "serviceId").map_err(message)?,
            Some(Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000")?)
        );

        let refused =
            |result: Result<(), McpToolFailure>| result.err().map(|f| (f.status_code, f.message));
        assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": "deploy" })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "Invalid 'eventType': \"deploy\". Expected one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
        assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": 1 })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "'eventType' must be one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
        assert_eq!(
            refused(
                read_optional_uuid(&arguments(json!({ "serviceId": "svc" })), "serviceId")
                    .map(|_| ())
            ),
            Some((
                Some(400),
                "'serviceId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\"."
                    .to_owned()
            ))
        );
        assert_eq!(
            refused(
                read_optional_string(&arguments(json!({ "serviceName": 7 })), "serviceName")
                    .map(|_| ())
            ),
            Some((Some(400), "'serviceName' must be a string.".to_owned()))
        );
        assert_eq!(
            refused(assert_allowed_arguments(
                RECORD_DEPLOYMENT_TOOL_NAME,
                &RECORD_DEPLOYMENT_ARGUMENTS,
                &arguments(json!({ "title": "t", "url": "u", "commit": "c" }))
            )),
            Some((
                Some(400),
                "Unexpected argument(s) for 'record_deployment': commit, url.".to_owned()
            ))
        );
        Ok(())
    }

    #[test]
    fn the_answer_links_to_the_projects_dashboard() {
        assert_eq!(
            dashboard_url(
                Some("https://oneuptime.example/dashboard/ "),
                "p-1",
                "/metrics"
            ),
            Some("https://oneuptime.example/dashboard/p-1/metrics".to_owned())
        );
        assert_eq!(dashboard_url(Some("  "), "p-1", "metrics"), None);
        assert_eq!(dashboard_url(None, "p-1", "metrics"), None);
        assert_eq!(encode_uri_component("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
    }
}
