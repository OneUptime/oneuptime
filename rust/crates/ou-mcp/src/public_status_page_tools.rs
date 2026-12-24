//! The public status page tools of OneUptime's MCP server (Node's `PublicStatusPageTools.ts`):
//! what a public status page shows - its overview, incidents, scheduled maintenance and
//! announcements - read from the status page's own routes, without credentials, for a page whose
//! owner left MCP access on. Before #14465 these answered "Operational" for any address.

use crate::api_client::McpApiClient;
use crate::catalog::{McpOperation, McpToolAccess, McpToolDescriptor, ToolAnnotations};
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `get_public_status_page_overview`.
pub const OVERVIEW_TOOL_NAME: &str = "get_public_status_page_overview";
/// `get_public_status_page_incidents`.
pub const INCIDENTS_TOOL_NAME: &str = "get_public_status_page_incidents";
/// `get_public_status_page_scheduled_maintenance`.
pub const SCHEDULED_MAINTENANCE_TOOL_NAME: &str = "get_public_status_page_scheduled_maintenance";
/// `get_public_status_page_announcements`.
pub const ANNOUNCEMENTS_TOOL_NAME: &str = "get_public_status_page_announcements";

/// The tools this module runs.
pub const PUBLIC_STATUS_PAGE_TOOL_NAMES: &[&str] = &[
    OVERVIEW_TOOL_NAME,
    INCIDENTS_TOOL_NAME,
    SCHEDULED_MAINTENANCE_TOOL_NAME,
    ANNOUNCEMENTS_TOOL_NAME,
];

/// Whether this module runs the tool `name` (`isPublicStatusPageTool`).
pub fn is_public_status_page_tool(name: &str) -> bool {
    PUBLIC_STATUS_PAGE_TOOL_NAMES.contains(&name)
}

const USAGE: &str = "This tool does NOT require an API key and works with public status pages.

Status page owners can disable MCP access for their status page. If disabled, this tool returns an error and the data must be read from the status page website or its RSS feed instead.

USAGE:
- By domain: statusPageIdOrDomain = \"status.company.com\"
- By ID: statusPageIdOrDomain = \"550e8400-e29b-41d4-a716-446655440000\"";

fn tool(name: &str, title: &str, description: String, input_schema: Value) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.to_owned(),
        description,
        input_schema,
        // readOnlyToolAnnotations({ openWorld: true }): it reads pages beyond the caller's project.
        annotations: ToolAnnotations {
            title: title.to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: true,
        },
        access: McpToolAccess::Public,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }
}

fn schema(id_key: Option<(&str, &str)>) -> Value {
    let page = match id_key {
        Some(_) => "The status page ID (UUID) or domain name (e.g., 'status.company.com')",
        None => "The status page ID (UUID) or domain name (e.g., 'status.company.com'). Use domain for public status pages with custom domains.",
    };
    let mut properties = Map::new();
    properties.insert(
        "statusPageIdOrDomain".to_owned(),
        json!({ "type": "string", "description": page }),
    );
    if let Some((key, description)) = id_key {
        properties.insert(
            key.to_owned(),
            json!({ "type": "string", "description": description }),
        );
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["statusPageIdOrDomain"],
        "additionalProperties": false,
    })
}

/// The four tools, as Node's `generatePublicStatusPageTools` describes them.
pub fn public_status_page_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        tool(
            OVERVIEW_TOOL_NAME,
            "Get Status Page Overview",
            format!("Get the complete overview of a public status page including current status, resources, active incidents, scheduled maintenance, and announcements.\n\n{USAGE}\n\nRETURNS:\n- Status page metadata (name, description, branding)\n- Resources and their current status\n- Active incidents\n- Upcoming scheduled maintenance\n- Active announcements\n- Monitor status history"),
            schema(None),
        ),
        tool(
            INCIDENTS_TOOL_NAME,
            "Get Status Page Incidents",
            format!("Get incidents from a public status page.\n\n{USAGE}\n\nRETURNS:\n- List of incidents (active and recent history)\n- Incident details (title, description, severity)\n- Incident timeline and state changes\n- Public notes/updates for each incident"),
            schema(Some(("incidentId", "Optional: Specific incident ID to fetch details for"))),
        ),
        tool(
            SCHEDULED_MAINTENANCE_TOOL_NAME,
            "Get Status Page Maintenance",
            format!("Get maintenance events from a public status page.\n\n{USAGE}\n\nRETURNS:\n- List of maintenance events (upcoming and ongoing)\n- Maintenance details (title, description, scheduled times)\n- Maintenance timeline and state changes\n- Public notes/updates for each maintenance event"),
            schema(Some((
                "scheduledMaintenanceId",
                "Optional: Specific scheduled maintenance ID to fetch details for",
            ))),
        ),
        tool(
            ANNOUNCEMENTS_TOOL_NAME,
            "Get Status Page Announcements",
            format!("Get announcements from a public status page.\n\n{USAGE}\n\nRETURNS:\n- List of active announcements\n- Announcement details (title, description, dates)"),
            schema(Some((
                "announcementId",
                "Optional: Specific announcement ID to fetch details for",
            ))),
        ),
    ]
}

/// A status page ID or a host name, nothing that could reach past the route's path segment
/// (`isValidStatusPageIdentifier`).
fn is_valid_identifier(value: &str) -> bool {
    if Uuid::parse_str(value).is_ok() && value.len() == 36 {
        return true;
    }
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && value.len() <= 254
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn is_uuid(value: &str) -> bool {
    value.len() == 36 && Uuid::parse_str(value).is_ok()
}

/// The status page `id_or_domain` names (`resolveStatusPageIdOrNull`): a custom domain - one
/// with a dot - by its verified domain, else its ID.
async fn resolve_status_page(service: &PgService, id_or_domain: &str) -> Option<Uuid> {
    let root = InteractionProps::root();
    if !id_or_domain.contains('.') {
        return Uuid::parse_str(id_or_domain).ok();
    }
    let domains = service
        .find_by(
            find_table("StatusPageDomain")?,
            json!({ "fullDomain": id_or_domain })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            Some(
                &json!({ "statusPageId": true, "domainId": true })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
            None,
            0,
            10,
            &root,
            false,
        )
        .await
        .ok()?;
    for row in domains.rows {
        let id_of = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .and_then(|raw| Uuid::parse_str(raw).ok())
        };
        let (Some(status_page_id), Some(domain_id)) = (id_of("statusPageId"), id_of("domainId"))
        else {
            continue;
        };
        let verified = service
            .find_one_by_id(
                find_table("Domain")?,
                domain_id,
                Some(
                    &json!({ "isVerified": true })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ),
                &root,
            )
            .await
            .ok()
            .flatten()
            .is_some_and(|domain| domain.get("isVerified") == Some(&Value::Bool(true)));
        if verified {
            return Some(status_page_id);
        }
    }
    None
}

/// Whether the page's owner left MCP access on, and it is not archived (`isMcpServerEnabled`).
async fn is_mcp_server_enabled(service: &PgService, id_or_domain: &str) -> bool {
    let Some(status_page_id) = resolve_status_page(service, id_or_domain).await else {
        return false;
    };
    let Some(table) = find_table("StatusPage") else {
        return false;
    };
    service
        .find_by(
            table,
            json!({
                "_id": status_page_id.to_string(),
                "enableMcpServer": true,
                "isArchived": false,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            Some(
                &json!({ "_id": true })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await
        .is_ok_and(|found| !found.rows.is_empty())
}

/// Runs the public status page tool `name` (`handlePublicStatusPageTool`), or `None` when this
/// module does not run it. A refusal is an `Err` the agent reads as a failed call.
pub async fn run_public_status_page_tool(
    service: &PgService,
    api: Option<&dyn McpApiClient>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Result<Value, String>> {
    if !is_public_status_page_tool(name) {
        return None;
    }
    Some(run(service, api, name, args).await)
}

async fn run(
    service: &PgService,
    api: Option<&dyn McpApiClient>,
    name: &str,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let id_or_domain = match args.get("statusPageIdOrDomain") {
        Some(Value::String(value)) if !value.is_empty() => value.as_str(),
        _ => return Err("statusPageIdOrDomain is required".to_owned()),
    };
    if !is_valid_identifier(id_or_domain) {
        return Err(format!(
            "Invalid statusPageIdOrDomain '{id_or_domain}': expected a UUID or a domain name like \"status.company.com\"."
        ));
    }
    for key in ["incidentId", "scheduledMaintenanceId", "announcementId"] {
        match args.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(value)) if value.is_empty() || is_uuid(value) => {}
            Some(_) => return Err(format!("Invalid {key}: expected a UUID.")),
        }
    }
    if !is_mcp_server_enabled(service, id_or_domain).await {
        return Err(format!(
            "Status page '{id_or_domain}' is not available over MCP."
        ));
    }
    let api = api.ok_or_else(|| {
        format!("Failed to execute {name}: this server cannot read status pages for MCP tools.")
    })?;

    let detail = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let (route, operation, detail_key, detail_id) = match name {
        OVERVIEW_TOOL_NAME => ("overview", "get_overview", None, None),
        INCIDENTS_TOOL_NAME => (
            "incidents",
            "get_incidents",
            Some("incidentId"),
            detail("incidentId"),
        ),
        SCHEDULED_MAINTENANCE_TOOL_NAME => (
            "scheduled-maintenance-events",
            "get_scheduled_maintenance",
            Some("scheduledMaintenanceId"),
            detail("scheduledMaintenanceId"),
        ),
        _ => (
            "announcements",
            "get_announcements",
            Some("announcementId"),
            detail("announcementId"),
        ),
    };
    let path = match &detail_id {
        Some(id) => format!("/api/status-page/{route}/{id_or_domain}/{id}"),
        None => format!("/api/status-page/{route}/{id_or_domain}"),
    };
    let response = api
        .post_json(&path, json!({}), &[])
        .await
        .map_err(|error| format!("Failed to execute {name}: {error}"))?;
    if !response.is_success() {
        return Err(format!(
            "Failed to execute {name}: Error: API request failed: {} - {}",
            response.status,
            response.error_message()
        ));
    }
    let mut answer = Map::new();
    answer.insert("success".to_owned(), Value::Bool(true));
    answer.insert("operation".to_owned(), json!(operation));
    answer.insert("statusPageIdOrDomain".to_owned(), json!(id_or_domain));
    if let Some(key) = detail_key {
        answer.insert(key.to_owned(), json!(detail_id));
    }
    answer.insert("data".to_owned(), response.body);
    Ok(Value::Object(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_ids_or_host_names() {
        assert!(is_valid_identifier("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_valid_identifier("status.company.com"));
        assert!(!is_valid_identifier("../admin"));
        assert!(!is_valid_identifier("status.company.com/x?y=1"));
        assert!(!is_valid_identifier(""));
        assert!(!is_valid_identifier("-status"));
    }
}
