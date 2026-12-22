use serde_json::{json, Map};

use super::*;

#[test]
fn external_mcp_settings_validation_covers_urls_headers_secrets_sign_in_and_timeouts() {
    assert_eq!(
        ExternalMcpServerAuthType::of(Some(&json!("None"))),
        Some(ExternalMcpServerAuthType::None)
    );
    assert_eq!(
        ExternalMcpServerAuthType::of(Some(&json!("BearerToken"))),
        Some(ExternalMcpServerAuthType::BearerToken)
    );
    assert_eq!(
        ExternalMcpServerAuthType::of(Some(&json!("Headers"))),
        Some(ExternalMcpServerAuthType::Headers)
    );
    assert_eq!(
        ExternalMcpServerAuthType::of(Some(&json!("OAuthClientCredentials"))),
        Some(ExternalMcpServerAuthType::OAuthClientCredentials)
    );
    assert_eq!(
        ExternalMcpServerAuthType::read(Some(&json!("Bogus"))),
        ExternalMcpServerAuthType::None
    );

    // URL validation branches
    assert!(server_url_problem(None).is_some());
    assert!(server_url_problem(Some(&json!("   "))).is_some());
    let huge_url = format!(
        "https://example.com/{}",
        "a".repeat(MAX_EXTERNAL_MCP_URL_CHARS)
    );
    assert!(server_url_problem(Some(&json!(huge_url))).is_some());
    assert!(server_url_problem(Some(&json!("not a url"))).is_some());
    assert!(server_url_problem(Some(&json!("ftp://example.com/mcp"))).is_some());
    assert!(server_url_problem(Some(&json!("https://user:pass@example.com/mcp"))).is_some());
    assert_eq!(
        server_url_problem(Some(&json!("https://mcp.example.com/mcp"))),
        None
    );

    // read_headers dedupe & trimming
    assert!(read_headers(None).is_empty());
    let parsed_headers = read_headers(Some(&json!({
        "X-One": " first ",
        " X-One ": "second",
        "NonString": 123,
        "Empty": "   "
    })));
    assert_eq!(
        parsed_headers,
        vec![("X-One".to_string(), "first".to_string())]
    );

    // headers_problem branches
    assert!(headers_problem(None).is_some());
    assert!(headers_problem(Some(&json!({}))).is_some());
    assert!(headers_problem(Some(&json!({ RUNNER_PROXY_METADATA_KEY: {"bad": true} }))).is_some());
    let mut too_many = Map::new();
    for i in 0..=MAX_EXTERNAL_MCP_SERVER_HEADERS {
        too_many.insert(format!("X-H-{i}"), json!("val"));
    }
    assert!(headers_problem(Some(&Value::Object(too_many))).is_some());
    assert!(headers_problem(Some(&json!({"Bad Name": "v"}))).is_some());
    assert!(headers_problem(Some(&json!({"Host": "example.com"}))).is_some());
    assert!(headers_problem(Some(&json!({"X-Key": "a", "x-key": "b"}))).is_some());
    assert!(headers_problem(Some(&json!({"X-Key": "   "}))).is_some());
    assert!(headers_problem(Some(&json!({"X-Key": "line1\nline2"}))).is_some());
    assert_eq!(
        headers_problem(Some(
            &json!({"X-Api-Key": "ok\tval", RUNNER_PROXY_METADATA_KEY: null})
        )),
        None
    );

    // sign_in_problem across all auth types and edit vs create
    assert_eq!(sign_in_problem(&Map::new(), false), None);
    let mut bearer = Map::new();
    bearer.insert("authType".to_string(), json!("BearerToken"));
    assert!(sign_in_problem(&bearer, false).is_some());
    assert_eq!(sign_in_problem(&bearer, true), None);
    bearer.insert("bearerToken".to_string(), json!("bad\ntoken"));
    assert!(sign_in_problem(&bearer, false).is_some());
    bearer.insert(
        "bearerToken".to_string(),
        json!("x".repeat(MAX_EXTERNAL_MCP_SECRET_CHARS + 1)),
    );
    assert!(sign_in_problem(&bearer, false).is_some());
    bearer.insert("bearerToken".to_string(), json!("valid-token"));
    assert_eq!(sign_in_problem(&bearer, false), None);

    let mut hdrs = Map::new();
    hdrs.insert("authType".to_string(), json!("Headers"));
    assert!(sign_in_problem(&hdrs, false).is_some());
    assert_eq!(sign_in_problem(&hdrs, true), None);

    let mut oauth = Map::new();
    oauth.insert("authType".to_string(), json!("OAuthClientCredentials"));
    assert!(sign_in_problem(&oauth, false).is_some());
    oauth.insert(
        "oauthTokenUrl".to_string(),
        json!("https://auth.example.com/token"),
    );
    assert!(sign_in_problem(&oauth, false).is_some());
    oauth.insert("oauthClientId".to_string(), json!("cid"));
    assert!(sign_in_problem(&oauth, false).is_some());
    oauth.insert("oauthClientSecret".to_string(), json!("csecret"));
    assert_eq!(sign_in_problem(&oauth, false), None);
    assert_eq!(
        sign_in_problem(
            &Map::from_iter([("authType".to_string(), json!("None"))]),
            false
        ),
        None
    );
    assert!(sign_in_problem(
        &Map::from_iter([("authType".to_string(), json!("Other"))]),
        false
    )
    .is_some());

    // tool_call_timeout_problem & read_tool_call_timeout_ms
    assert_eq!(tool_call_timeout_problem(None), None);
    assert_eq!(tool_call_timeout_problem(Some(&json!(""))), None);
    assert_eq!(tool_call_timeout_problem(Some(&json!("   "))), None);
    assert_eq!(tool_call_timeout_problem(Some(&json!(30))), None);
    assert_eq!(tool_call_timeout_problem(Some(&json!("60"))), None);
    assert!(tool_call_timeout_problem(Some(&json!("12.5"))).is_some());
    assert!(tool_call_timeout_problem(Some(&json!(0))).is_some());
    assert!(tool_call_timeout_problem(Some(&json!(true))).is_some());

    assert_eq!(read_tool_call_timeout_ms(None), None);
    assert_eq!(read_tool_call_timeout_ms(Some(&json!(0))), None);
    assert_eq!(read_tool_call_timeout_ms(Some(&json!("bad"))), None);
    assert_eq!(read_tool_call_timeout_ms(Some(&json!(15))), Some(15_000));
    assert_eq!(read_tool_call_timeout_ms(Some(&json!("45"))), Some(45_000));
    assert_eq!(
        read_tool_call_timeout_ms(Some(&json!(999_999))),
        Some(MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as u64)
    );
}
