use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::*;

#[test]
fn external_mcp_server_hooks_cover_auth_columns_timeout_and_unread_headers() {
    let limit = format!("at most {MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT} MCP servers");
    assert!(EXTERNAL_MCP_SERVER_LIMIT_MESSAGE.contains(&limit));
    assert_eq!(
        columns_of_auth_type(ExternalMcpServerAuthType::OAuthClientCredentials).len(),
        5
    );
    assert_eq!(
        columns_of_auth_type(ExternalMcpServerAuthType::BearerToken),
        &["bearerToken"]
    );
    assert_eq!(
        columns_of_auth_type(ExternalMcpServerAuthType::Headers),
        &["headers"]
    );
    assert!(columns_of_auth_type(ExternalMcpServerAuthType::None).is_empty());

    // Timeout parsing: blank -> null; non-digits -> unchanged; digits -> parsed
    let mut data = Map::new();
    data.insert("toolCallTimeoutInSeconds".to_string(), json!("   "));
    read_tool_call_timeout_write(&mut data);
    assert_eq!(data.get("toolCallTimeoutInSeconds"), Some(&Value::Null));

    let mut bad = Map::new();
    bad.insert("toolCallTimeoutInSeconds".to_string(), json!("12abc"));
    read_tool_call_timeout_write(&mut bad);
    assert_eq!(bad.get("toolCallTimeoutInSeconds"), Some(&json!("12abc")));

    // The service has decrypted the headers it read: a value that still looks encrypted could not
    // be (#21464), or was typed so, and is none. It is not decrypted a second time.
    let unread = ou_crypto::encrypt("secret-api-key", "mcp-hook-secret-key");
    let mut row = PgRow::new();
    row.insert(
        "headers".to_string(),
        json!({ "X-Unread": unread, "X-Plain": "hello" }),
    );
    clear_unread_headers(&mut row);
    assert_eq!(
        row["headers"],
        json!({ "X-Unread": "", "X-Plain": "hello" })
    );
}
