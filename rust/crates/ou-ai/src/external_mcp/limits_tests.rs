use std::time::Duration;

use ou_config::EnvSource;

use super::*;

#[test]
fn mcp_timeouts_default_from_env_and_duration_accessors_cover_bounds() {
    let default = McpTimeouts::default();
    assert_eq!(default.connect(), Duration::from_millis(20_000));
    assert_eq!(default.list(), Duration::from_millis(30_000));
    assert_eq!(default.call_ms, 300_000);

    let env_valid = EnvSource::from_pairs([
        (EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR, "5000"),
        (EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR, "15000"),
        (EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR, "120000"),
    ]);
    let parsed = McpTimeouts::from_env(&env_valid);
    assert_eq!(parsed.connect(), Duration::from_millis(5_000));
    assert_eq!(parsed.list(), Duration::from_millis(15_000));
    assert_eq!(parsed.call_ms, 120_000);

    // Out-of-range and non-numeric values fall back cleanly to defaults
    let env_bad = EnvSource::from_pairs([
        (EXTERNAL_MCP_CONNECT_TIMEOUT_ENV_VAR, "10"),
        (EXTERNAL_MCP_LIST_TIMEOUT_ENV_VAR, "not-a-number"),
        (EXTERNAL_MCP_TOOL_CALL_TIMEOUT_ENV_VAR, "999999999"),
    ]);
    let fallback = McpTimeouts::from_env(&env_bad);
    assert_eq!(fallback, default);
}
