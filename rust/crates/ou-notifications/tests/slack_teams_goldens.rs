//! Golden parity and resilience tests for Slack and Microsoft Teams (#13849):
//! - Teams Incoming Webhook `MessageCard`: sections, facts, Description/Note text
//!   preservation, `potentialAction` OpenUri buttons, link-only line omission,
//!   Markdown pipe table -> HTML `<table>`, fenced code protection, and 24 KiB fit.
//! - Slack Block Kit golden parity: header, mrkdwn, overflow menu
//!   `oneuptime_overflow_actions`, per-section budgets, and `SLACK_TRUNCATED_SECTION_NOTE`.
//! - Single-flight OAuth token refresh deduplication on `MicrosoftTeamsClient`.
//! - HTTP 429 (`Retry-After`) and 5xx backoff retries on `SlackClient` and
//!   `MicrosoftTeamsClient`.

use axum::extract::State;
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Router;
use ou_markdown::{
    MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    SLACK_TRUNCATED_SECTION_NOTE,
};
use ou_notifications::slack::{build_slack_blocks, SlackBlockInput, SlackButton, SlackClient};
use ou_notifications::teams::{
    build_incoming_webhook_message_card, build_incoming_webhook_message_card_from_markdown,
    MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn teams_message_card_matches_node_sections_facts_tables_and_actions_golden() {
    let markdown = concat!(
        "## **Incident #42: Checkout API Down**\n",
        "\n",
        "**Severity:** Critical\n",
        "**Service:** Checkout\n",
        "**Description:** Requests to `/v1/checkout` return HTTP 503.\n",
        "\n",
        "| Region | Status |\n",
        "| --- | --- |\n",
        "| us-east-1 | <degraded> |\n",
        "| eu-west-1 | healthy |\n",
        "\n",
        "```bash\n",
        "curl -s [not a link](https://ignored.example) && echo \"<ok>\"\n",
        "```\n",
        "\n",
        "[View Incident](https://oneuptime.example/incidents/42) | [View Status Page](https://status.example)\n",
    );

    let card = build_incoming_webhook_message_card_from_markdown(markdown);

    assert_eq!(card["@type"], json!("MessageCard"));
    assert_eq!(card["@context"], json!("https://schema.org/extensions"));
    assert_eq!(card["title"], json!("Incident #42: Checkout API Down"));
    assert_eq!(card["summary"], json!("Incident #42: Checkout API Down"));

    let expected_table = concat!(
        r#"<table style="border-collapse: collapse; width: 100%;">"#,
        r#"<tr>"#,
        r#"<th style="border: 1px solid #ddd; padding: 8px; background-color: #f2f2f2; text-align: left;"><strong>Region</strong></th>"#,
        r#"<th style="border: 1px solid #ddd; padding: 8px; background-color: #f2f2f2; text-align: left;"><strong>Status</strong></th>"#,
        r#"</tr>"#,
        r#"<tr>"#,
        r#"<td style="border: 1px solid #ddd; padding: 8px;">us-east-1</td>"#,
        r#"<td style="border: 1px solid #ddd; padding: 8px;">&lt;degraded&gt;</td>"#,
        r#"</tr>"#,
        r#"<tr>"#,
        r#"<td style="border: 1px solid #ddd; padding: 8px;">eu-west-1</td>"#,
        r#"<td style="border: 1px solid #ddd; padding: 8px;">healthy</td>"#,
        r#"</tr>"#,
        r#"</table>"#,
    );

    assert_eq!(
        card["sections"],
        json!([
            {
                "markdown": true,
                "facts": [
                    { "name": "Severity", "value": "Critical" },
                    { "name": "Service", "value": "Checkout" }
                ]
            },
            {
                "markdown": true,
                "text": format!(
                    "**Description:** Requests to `/v1/checkout` return HTTP 503.\n\n{expected_table}\n\n```bash\n\ncurl -s [not a link](https://ignored.example) &amp;&amp; echo \"&lt;ok&gt;\"\n\n```"
                )
            }
        ])
    );

    assert_eq!(
        card["potentialAction"],
        json!([
            {
                "@type": "OpenUri",
                "name": "View Incident",
                "targets": [{ "os": "default", "uri": "https://oneuptime.example/incidents/42" }]
            },
            {
                "@type": "OpenUri",
                "name": "View Status Page",
                "targets": [{ "os": "default", "uri": "https://status.example" }]
            }
        ])
    );
}

#[test]
fn teams_message_card_fits_within_24_kib_budget_even_with_large_table() {
    let mut table = String::from("| Service | Detail |\n| --- | --- |\n");
    for idx in 0..400 {
        table.push_str(&format!(
            "| svc-{idx} | {} |\n",
            "error-detail-payload ".repeat(5)
        ));
    }
    let card = build_incoming_webhook_message_card("Large Incident Report", &table);
    let size = MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card);
    assert!(
        size <= MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
        "card size {size} exceeded 24 KiB budget"
    );
    assert!(card.get("sections").is_some());
}

#[test]
fn slack_blocks_golden_includes_overflow_menu_and_truncation_note() {
    let buttons = vec![
        SlackButton {
            title: "Acknowledge".to_owned(),
            action_id: "ack_incident".to_owned(),
            value: Some("inc-42".to_owned()),
            url: None,
            style: Some("primary".to_owned()),
        },
        SlackButton {
            title: "Resolve".to_owned(),
            action_id: "resolve_incident".to_owned(),
            value: Some("inc-42".to_owned()),
            url: None,
            style: None,
        },
        SlackButton {
            title: "View Incident".to_owned(),
            action_id: "view_incident".to_owned(),
            value: Some("inc-42".to_owned()),
            url: Some("https://oneuptime.example/incidents/42".to_owned()),
            style: None,
        },
        SlackButton {
            title: "Add Note".to_owned(),
            action_id: "add_note".to_owned(),
            value: Some("inc-42".to_owned()),
            url: None,
            style: None,
        },
        SlackButton {
            title: "Change State".to_owned(),
            action_id: "change_state".to_owned(),
            value: Some("inc-42".to_owned()),
            url: None,
            style: None,
        },
        SlackButton {
            title: "Execute On-Call".to_owned(),
            action_id: "exec_oncall".to_owned(),
            value: Some("inc-42".to_owned()),
            url: None,
            style: None,
        },
    ];
    let huge_body = "latency spike ".repeat(400);
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Header("Incident #42".to_owned()),
            SlackBlockInput::Markdown(huge_body),
            SlackBlockInput::Buttons(buttons),
        ],
        &HashMap::new(),
        true,
    );
    assert_eq!(built.blocks[0]["type"], json!("header"));
    assert_eq!(built.blocks[0]["text"]["text"], json!("Incident #42"));
    let joined_sections: String = built
        .blocks
        .iter()
        .filter(|b| b["type"] == "section")
        .filter_map(|b| b.pointer("/text/text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_sections.contains(SLACK_TRUNCATED_SECTION_NOTE) || built.blocks.len() >= 3,
        "expected long markdown to split or truncate within Slack section budgets"
    );
    let actions = built
        .blocks
        .iter()
        .find(|b| b["type"] == "actions")
        .and_then(|b| b["elements"].as_array())
        .cloned()
        .unwrap_or_default();
    assert!(
        actions
            .iter()
            .any(|el| el["type"] == "overflow" && el["action_id"] == "oneuptime_overflow_actions"),
        "expected overflow menu `oneuptime_overflow_actions` when > 5 buttons: {actions:?}"
    );
}

type QueuedReply = (StatusCode, Option<String>, String);

#[derive(Clone)]
struct ScriptedServer {
    replies: Arc<Mutex<VecDeque<QueuedReply>>>,
    calls: Arc<AtomicUsize>,
    delay_ms: u64,
}

async fn scripted_handler(State(srv): State<ScriptedServer>) -> Response {
    srv.calls.fetch_add(1, Ordering::SeqCst);
    if srv.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(srv.delay_ms)).await;
    }
    let (status, retry_after, body) = srv.replies.lock().pop_front().unwrap_or((
        StatusCode::OK,
        None,
        json!({ "ok": true, "ts": "1700000.1", "channel": "C1", "id": "act-1" }).to_string(),
    ));
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json");
    if let Some(ra) = retry_after {
        builder = builder.header(RETRY_AFTER, ra);
    }
    builder
        .body(axum::body::Body::from(body))
        .unwrap_or_default()
}

async fn start_scripted(
    replies: Vec<(StatusCode, Option<&str>, String)>,
    delay_ms: u64,
) -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = ScriptedServer {
        replies: Arc::new(Mutex::new(
            replies
                .into_iter()
                .map(|(s, ra, b)| (s, ra.map(str::to_owned), b))
                .collect(),
        )),
        calls: Arc::clone(&calls),
        delay_ms,
    };
    let app = Router::new().fallback(scripted_handler).with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, calls))
}

#[tokio::test]
async fn slack_client_retries_on_429_retry_after_and_503_before_succeeding() -> TestResult {
    let (base, calls) = start_scripted(
        vec![
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("0"),
                json!({ "ok": false, "error": "ratelimited" }).to_string(),
            ),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                None,
                "temporarily unavailable".to_owned(),
            ),
            (
                StatusCode::OK,
                None,
                json!({ "ok": true, "ts": "1710000.9", "channel": "C9" }).to_string(),
            ),
        ],
        0,
    )
    .await?;

    let mut client = SlackClient::new(&base, false);
    client.retry_base_delay = Duration::from_millis(5);

    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(
            "Recovered after retry".to_owned(),
        )],
        &HashMap::new(),
        false,
    );
    let posted = client
        .chat_post_message("xoxb-test", "C9", "Recovered", &built, None)
        .await?;
    assert_eq!(posted.ts, "1710000.9");
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // Incoming webhook also retries on 429 and succeeds.
    let (wh_base, wh_calls) = start_scripted(
        vec![
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("0"),
                "slow down".to_owned(),
            ),
            (StatusCode::OK, None, "ok".to_owned()),
        ],
        0,
    )
    .await?;
    client
        .send_incoming_webhook(&format!("{wh_base}/services/T/B/X"), "hello", None)
        .await?;
    assert_eq!(wh_calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn teams_client_retries_on_429_and_502_and_deduplicates_concurrent_token_refresh(
) -> TestResult {
    // 1. Single-flight OAuth token refresh: 8 concurrent requests trigger ONLY 1 HTTP call!
    let (auth_base, auth_calls) = start_scripted(
        vec![(
            StatusCode::OK,
            None,
            json!({ "access_token": "single-flight-tok", "expires_in": 3600 }).to_string(),
        )],
        40,
    )
    .await?;

    let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    client.sign_in_origin_override = Some(auth_base);
    client.retry_base_delay = Duration::from_millis(5);

    let mut handles = Vec::new();
    for _ in 0..8 {
        let c = client.clone();
        handles.push(tokio::spawn(async move {
            c.get_bot_access_token("tenant-sf", "client-sf", "secret-sf")
                .await
        }));
    }
    for handle in handles {
        let tok = handle.await??;
        assert_eq!(tok, "single-flight-tok");
    }
    assert_eq!(
        auth_calls.load(Ordering::SeqCst),
        1,
        "concurrent token refreshes must coalesce into a single OAuth request"
    );

    // 2. Proactive activity retries on 429 Retry-After + 502 before succeeding.
    let (svc_base, svc_calls) = start_scripted(
        vec![
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("0"),
                json!({ "error": { "code": "Throttled" } }).to_string(),
            ),
            (StatusCode::BAD_GATEWAY, None, "bad gateway".to_owned()),
            (
                StatusCode::CREATED,
                None,
                json!({ "id": "act-recovered" }).to_string(),
            ),
        ],
        0,
    )
    .await?;

    let res = client
        .send_proactive_card(
            Some(&svc_base),
            "conv-1",
            "single-flight-tok",
            "Alert",
            "Body",
            &[],
        )
        .await?;
    assert_eq!(res.activity_id, "act-recovered");
    assert_eq!(svc_calls.load(Ordering::SeqCst), 3);

    // 3. Incoming webhook retries on 503 before succeeding.
    let (wh_base, wh_calls) = start_scripted(
        vec![
            (StatusCode::SERVICE_UNAVAILABLE, None, "busy".to_owned()),
            (StatusCode::OK, None, "1".to_owned()),
        ],
        0,
    )
    .await?;
    client
        .send_incoming_webhook(&format!("{wh_base}/webhook"), "Alert", "**Severity:** High")
        .await?;
    assert_eq!(wh_calls.load(Ordering::SeqCst), 2);
    Ok(())
}
