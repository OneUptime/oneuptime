use std::sync::Arc;

use ou_db_pg::{find_table, HookContext, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn external_mcp_server_hooks_cover_auth_columns_timeout_and_header_decryption() -> TestResult
{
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

    // decrypted_headers decrypts encrypted header values in-place under current and previous
    // secrets, leaves plaintext intact, and clears undecryptable ciphertext (#21464).
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "mcp-hook-secret-key";
    let previous = "mcp-hook-previous-key";
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            previous_encryption_secret: Some(previous.to_string()),
            ..PgServiceConfig::default()
        },
    ));
    let table = find_table("ExternalMcpServer").ok_or("ExternalMcpServer missing")?;
    let ctx = HookContext {
        service: &db,
        table,
    };
    let enc_current = ou_crypto::encrypt_with_salt("secret-api-key", secret, b"mcp-hk-1");
    let enc_previous = ou_crypto::encrypt_with_salt("rotated-api-key", previous, b"mcp-hk-2");
    // Deterministic salt so lenient wrong-key AES unpadding cannot randomly yield valid UTF-8.
    let enc_wrong =
        ou_crypto::encrypt_with_salt("unreachable-api-key", "unrelated-other-key", b"mcp-hk-3");
    let mut row: PgRow = Map::new();
    row.insert(
        "headers".to_string(),
        json!({
            "X-Api-Key": enc_current,
            "X-Rotated": enc_previous,
            "X-Unreadable": enc_wrong,
            "X-Plain": "hello",
        }),
    );
    decrypted_headers(&ctx, &mut row);
    assert_eq!(row["headers"]["X-Api-Key"], json!("secret-api-key"));
    assert_eq!(row["headers"]["X-Rotated"], json!("rotated-api-key"));
    assert_eq!(row["headers"]["X-Unreadable"], json!(""));
    assert_eq!(row["headers"]["X-Plain"], json!("hello"));

    Ok(())
}
