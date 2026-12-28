//! Who may run a tool, and what everyone else is told: nothing is read for them.

use serde_json::{json, Value};

use crate::harness::{mcp, seed, TestResult, PROJECT_A};

#[tokio::test]
async fn a_tool_reads_nothing_for_a_caller_it_is_not_for() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let open = mcp(&pool, client.clone(), "")?;
    let keys = &open.keys;

    let denied = |tool: &str| (403, format!("Permission denied for tool: {tool}"));
    for (key, tool, wanted) in [
        // None of the permissions the tool needs.
        (&keys.incidents_a, "search_logs", denied("search_logs")),
        (&keys.incidents_a, "get_trace", denied("get_trace")),
        // A team's block on one of them refuses the tool, though another is held.
        (
            &keys.blocked_from_logs_a,
            "log_histogram",
            denied("log_histogram"),
        ),
        (
            &keys.blocked_project,
            "search_logs",
            (403, "This project has been blocked.".to_owned()),
        ),
        // The Master API Key is no project's key.
        (
            &keys.master,
            "search_logs",
            (401, "Invalid API Key.".to_owned()),
        ),
    ] {
        assert_eq!(
            open.refusal(key, tool, json!({ "traceId": "a" })).await?,
            wanted,
            "{tool}"
        );
    }
    let unknown = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        open.refusal(&unknown, "search_logs", json!({})).await?,
        (401, "Invalid API Key.".to_owned())
    );
    // The same block leaves the other tools alone.
    open.read(&keys.blocked_from_logs_a, "query_traces", json!({}))
        .await?;
    let signed_in = open
        .call_signed_in("not-a-token", "search_logs", json!({}))
        .await?;
    assert_eq!(
        signed_in.err().and_then(|failure| failure.status_code),
        Some(401)
    );

    // A project named in the arguments is dropped with everything else the schema does not name:
    // the caller's own is read.
    let own = open
        .read(
            &keys.member_a,
            "search_logs",
            json!({ "projectId": crate::harness::PROJECT_B, "isRoot": true }),
        )
        .await?;
    assert!(
        own["citation"]["url"]
            .as_str()
            .is_some_and(|url| url.contains(PROJECT_A)),
        "{own}"
    );
    // Through oneuptime_call_read_tool, as directly.
    let (failed, through) = open
        .call(
            &keys.member_a,
            "oneuptime_call_read_tool",
            json!({ "tool": "search_logs", "arguments": {} }),
        )
        .await?;
    assert!(!failed, "{through}");
    assert_eq!(through["tool"], json!("search_logs"));

    // A server that keeps Traces on alone: Logs is refused, with who can switch it on.
    let without_logs = mcp(&pool, client, "traces")?;
    let (status, why) = without_logs
        .refusal(&without_logs.keys.member_a, "search_logs", json!({}))
        .await?;
    assert_eq!(status, 403, "{why}");
    assert!(
        why.starts_with("Logs is switched off on this server."),
        "{why}"
    );
    let traces: Value = without_logs
        .read(&without_logs.keys.member_a, "query_traces", json!({}))
        .await?;
    assert_eq!(traces["success"], json!(true));
    Ok(())
}
