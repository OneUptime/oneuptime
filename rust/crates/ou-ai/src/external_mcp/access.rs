//! Who may test a project's MCP server (Node's `ExternalMcpServerAPI.getExternalMcpServerToTest`):
//! a server administrator any server; a project's member who may change its MCP servers, one
//! of that project's own, read as an edit of it would be read; nobody else.

use ou_db_pg::{InteractionProps, UserType};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::store::{ExternalMcpServerStore, StoredMcpServer};
use crate::provider_test::{
    holds_any_of, NOT_AUTHORIZED_FOR_PROJECT_DATA_MESSAGE, PROJECT_ID_REQUIRED_MESSAGE,
    READ_ONLY_CREDENTIAL_MESSAGE,
};
use crate::AiError;

/// `EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE`.
pub const EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE: &str =
    "MCP server not found, or you do not have access to it.";
/// `EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE`.
pub const EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE: &str = "externalMcpServerId is required";
/// `EXTERNAL_MCP_SERVER_TEST_REFUSED_SENTENCE`.
pub const EXTERNAL_MCP_SERVER_TEST_REFUSED_SENTENCE: &str =
    "You do not have permission to test this MCP server.";

/// The table of a project's MCP servers.
const TABLE: &str = "ExternalMcpServer";

/// The permissions that may change an MCP server (`ExternalMcpServer.getUpdatePermissions`).
fn update_permissions() -> &'static [&'static str] {
    ou_schema_ir::find_pg_table(TABLE)
        .map(ou_schema_ir::PgTableDescriptor::update_permissions)
        .unwrap_or(&[])
}

/// `getExternalMcpServerTestRefusal`: the sentence, then who may.
pub fn external_mcp_server_test_refusal_message() -> String {
    let titles: Vec<&str> = update_permissions()
        .iter()
        .map(|permission| ou_schema_ir::permission_display_title(permission))
        .collect();
    format!(
        "{EXTERNAL_MCP_SERVER_TEST_REFUSED_SENTENCE} You need one of these permissions: {}.",
        titles.join(", ")
    )
}

/// `toServerId`: the server the body names.
pub fn server_id_of(body: &Map<String, Value>) -> Result<Uuid, AiError> {
    let not_found = || AiError::BadData(EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE.to_string());
    match body.get("externalMcpServerId") {
        None | Some(Value::Null) => Err(AiError::BadData(
            EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(id)) if id.is_empty() => Err(AiError::BadData(
            EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(id)) => Uuid::parse_str(id).map_err(|_| not_found()),
        Some(_) => Err(not_found()),
    }
}

/// `getExternalMcpServerToTest`: the server the body names, read with its secrets, once the
/// caller may test it. `caller` is `None` only where the routes run without authentication
/// (tests): the server is then read as OneUptime. Without a `store` (a state with no
/// database), no server is found.
pub async fn server_to_test(
    store: Option<&dyn ExternalMcpServerStore>,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<StoredMcpServer, AiError> {
    let id = server_id_of(body)?;
    if let Some(props) = caller.filter(|props| !(props.is_master_admin || props.is_root)) {
        // `CommonAPI.assertAuthenticatedProjectPrincipal`.
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))?;
        let is_api_key = props.user_type == UserType::Api;
        if (props.user_id.is_none() && !is_api_key) || props.tenant_access(&project_id).is_none() {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_DATA_MESSAGE.to_string(),
            ));
        }
        // `CommonAPI.assertPermittedInProject`.
        if !holds_any_of(props, &project_id, update_permissions()) {
            return Err(AiError::Forbidden(
                external_mcp_server_test_refusal_message(),
            ));
        }
        // `findOneUpdatableById`'s update rule (`getUpdatableQuery`): a credential issued for
        // reading only is refused as an edit would be, whichever server it names.
        if props.is_read_only_credential {
            return Err(AiError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()));
        }
    }
    let not_found = || AiError::BadData(EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE.to_string());
    let Some(store) = store else {
        return Err(not_found());
    };
    let props = caller.cloned().unwrap_or_else(InteractionProps::root);
    // `findOneUpdatableById`: the server's update rule on this row - another project's server
    // is not found.
    store
        .server_to_test(id, &props)
        .await?
        .ok_or_else(not_found)
}
