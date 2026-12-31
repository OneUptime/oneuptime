//! The tests a person sends to a notification method of their own, from User Settings >
//! Notification Methods: their Slack, Microsoft Teams or Mattermost account, and their webhook
//! (`POST /user-slack/test`, `/user-microsoft-teams/test`, `/user-mattermost/test` and
//! `/user-webhook/test`).
//!
//! A test that did not arrive is answered as a request that went well, with `ok` false and why:
//! the Dashboard takes any other answer for a test that was sent.

use super::*;

/// What a test that names no method is refused with.
const NO_ITEM_TO_TEST_MESSAGE: &str =
    "The request did not say which notification method to test. Reload the page and try again.";

const WEBHOOK_TEST_SENT_MESSAGE: &str =
    "Test webhook dispatched. Check the Webhook Logs and your endpoint for the delivered request.";

/// The longest another system's own words are answered with (Node's
/// `MAX_OTHER_SYSTEM_DETAILS_LENGTH`).
const MAX_DETAILS_CHARS: usize = 4_000;

/// A chat tool a person's pages reach them in.
struct ChatTool {
    /// What its methods are kept as.
    kind: &'static str,
    /// What the server's sender calls it.
    workspace_type: &'static str,
    /// Its name, as people read it.
    name: &'static str,
    /// What a test that was sent says.
    sent: &'static str,
}

const SLACK: ChatTool = ChatTool {
    kind: "slack",
    workspace_type: "Slack",
    name: "Slack",
    sent: "Test message sent. Check your Slack direct messages.",
};

const MICROSOFT_TEAMS: ChatTool = ChatTool {
    kind: "microsoft-teams",
    workspace_type: "MicrosoftTeams",
    name: "Microsoft Teams",
    sent: "Test message sent. Check your Microsoft Teams chats.",
};

const MATTERMOST: ChatTool = ChatTool {
    kind: "mattermost",
    workspace_type: "Mattermost",
    name: "Mattermost",
    sent: "Test message sent. Check your Mattermost direct messages.",
};

/// Asks that a test to oneself is sent in a project its sender is a member of, as a real page
/// through the same method would be: a method left behind in a project they have left sends
/// nothing. What a person may do is kept between requests, so their memberships are asked too.
pub(super) async fn assert_may_send_test_in(
    state: &CoreDomainState,
    headers: &HeaderMap,
    props: &InteractionProps,
    project: &str,
    user: &str,
) -> Result<(), DomainError> {
    assert_sender_is_member_of(props, Uuid::parse_str(project).ok())?;
    if !state.store.is_active_project_member(project, user).await? {
        return Err(DomainError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    assert_project_standing_for_member(state, headers, props, project, user).await
}

/// The method a test is to go to: one of the caller's own, in a project they are a member of.
async fn method_to_test(
    state: &CoreDomainState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    body: &Bytes,
    kind: &str,
) -> Result<TestableChannelRecord, DomainError> {
    let payload = parse_json_object(body)?;
    let props = authenticate(state, headers, HashMap::new(), query, Some(payload.clone())).await?;
    let user = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    let item = payload
        .get("itemId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .ok_or_else(|| DomainError::BadData(NO_ITEM_TO_TEST_MESSAGE.to_string()))?;
    let item = parse_uuid(item, CHANNEL_NOT_FOUND_MESSAGE)?;
    // Somebody else's method is answered as one that is gone: the answer never says that an id
    // is another person's.
    let method = state
        .store
        .get_testable_channel(kind, &item)
        .await?
        .filter(|method| method.user_id.eq_ignore_ascii_case(&user))
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    assert_may_send_test_in(state, headers, &props, &method.project_id, &user).await?;
    Ok(method)
}

/// What a test through `method` is logged as being about.
fn about(method: &TestableChannelRecord) -> NotificationAbout {
    NotificationAbout {
        project_id: Uuid::parse_str(&method.project_id).ok(),
        user_id: Uuid::parse_str(&method.user_id).ok(),
        ..NotificationAbout::default()
    }
}

async fn test_chat_account(
    state: &CoreDomainState,
    tool: &ChatTool,
    method: &TestableChannelRecord,
) -> Result<Json<Value>, DomainError> {
    if method.target.trim().is_empty() || !method.is_verified {
        return Err(DomainError::BadData(format!(
            "This {} account is not verified. Please remove it and add it again.",
            tool.name
        )));
    }
    if let Some(pool) = state.store.pg_pool() {
        let message = format!(
            "👋 This is a OneUptime test notification. Your {} account can receive on-call notifications.",
            tool.name
        );
        let outcome = build_live_channel_dispatcher(state, pool)
            .send_workspace_dm(
                tool.workspace_type,
                &method.target,
                "Test notification",
                &message,
                &about(method),
            )
            .await;
        if !outcome.sent {
            return Ok(Json(chat_test_not_sent(tool, &outcome.status_message)));
        }
    }
    Ok(Json(json!({ "ok": true, "statusMessage": tool.sent })))
}

/// What a chat test answers when its message was not sent (Node's
/// `getWorkspaceTestSendFailureAnswer`): OneUptime's words, and beside them the tool's own,
/// which the Dashboard folds under Details.
fn chat_test_not_sent(tool: &ChatTool, said: &str) -> Value {
    let said = said.trim();
    let marker = format!(" {} said: ", tool.name);
    let (reason, details) = said.rsplit_once(&marker).unwrap_or((said, ""));
    let (reason, details) = (reason.trim(), details.trim());
    let details = details.strip_suffix('.').unwrap_or(details);
    let reason = if reason.is_empty() {
        format!(
            "The test message was not sent, and {} did not say why. Try again in a moment.",
            tool.name
        )
    } else {
        reason.to_string()
    };
    let mut answer = json!({ "ok": false, "statusMessage": reason });
    if !details.is_empty() && details != reason {
        answer["otherSystemDetails"] = Value::String(cut_details(details));
    }
    answer
}

/// Another system's words, cut where they are longer than an answer keeps.
fn cut_details(words: &str) -> String {
    if words.chars().count() <= MAX_DETAILS_CHARS {
        return words.to_string();
    }
    let kept: String = words.chars().take(MAX_DETAILS_CHARS - 1).collect();
    format!("{kept}…")
}

pub(super) async fn test_slack_account(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let method = method_to_test(&state, &headers, query, &body, SLACK.kind).await?;
    test_chat_account(&state, &SLACK, &method).await
}

pub(super) async fn test_microsoft_teams_account(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let method = method_to_test(&state, &headers, query, &body, MICROSOFT_TEAMS.kind).await?;
    test_chat_account(&state, &MICROSOFT_TEAMS, &method).await
}

pub(super) async fn test_mattermost_account(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let method = method_to_test(&state, &headers, query, &body, MATTERMOST.kind).await?;
    test_chat_account(&state, &MATTERMOST, &method).await
}

/// A person's webhook gets a request like a real page's, signed with its secret when it has
/// one, and is answered with what the endpoint said to it.
pub(super) async fn test_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let method = method_to_test(&state, &headers, query, &body, "webhook").await?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(webhook_test_answer(true, "")));
    };
    let test = json!({
        "eventType": "test",
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "projectId": method.project_id,
        "userId": method.user_id,
        "message": "This is a OneUptime test webhook. Your endpoint is reachable.",
    });
    let outcome = build_live_channel_dispatcher(&state, pool)
        .send_webhook(
            &method.target,
            method.secret.as_deref(),
            Some("test"),
            &test,
            &about(&method),
        )
        .await;
    Ok(Json(webhook_test_answer(
        outcome.sent,
        &outcome.status_message,
    )))
}

/// What a webhook's test answers, out of the words its delivery was logged with: the endpoint's
/// own status, or none when the request never reached it, and then why.
fn webhook_test_answer(is_sent: bool, logged: &str) -> Value {
    let status = endpoint_status(logged);
    let message = match status {
        _ if is_sent => WEBHOOK_TEST_SENT_MESSAGE.to_string(),
        Some(status) => format!(
            "Test webhook dispatch failed (status {status}). Check the Webhook Logs for details."
        ),
        None => logged.to_string(),
    };
    json!({ "ok": is_sent, "responseStatusCode": status, "statusMessage": message })
}

/// The status in "Webhook delivered successfully (HTTP 200)." and "Webhook endpoint returned
/// status 503 after 3 attempts.".
fn endpoint_status(logged: &str) -> Option<u16> {
    let after = |words: &str| logged.split_once(words).map(|(_, rest)| rest);
    let rest = after("(HTTP ").or_else(|| after("returned status "))?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_test_that_was_not_sent_says_why_and_what_the_tool_said() {
        let words = "The Slack channel is archived. Unarchive it in Slack, or pick another channel. Slack said: is_archived.";
        assert_eq!(
            chat_test_not_sent(&SLACK, words),
            json!({
                "ok": false,
                "statusMessage": "The Slack channel is archived. Unarchive it in Slack, or pick another channel.",
                "otherSystemDetails": "is_archived",
            })
        );
        // Words of OneUptime's own have nothing beside them.
        assert_eq!(
            chat_test_not_sent(&MATTERMOST, "This project is not connected to Mattermost."),
            json!({ "ok": false, "statusMessage": "This project is not connected to Mattermost." })
        );
        assert_eq!(
            chat_test_not_sent(&MICROSOFT_TEAMS, " "),
            json!({
                "ok": false,
                "statusMessage": "The test message was not sent, and Microsoft Teams did not say why. Try again in a moment.",
            })
        );
        let long = format!("It was refused. Slack said: {}.", "x".repeat(5_000));
        let answer = chat_test_not_sent(&SLACK, &long);
        let details = answer["otherSystemDetails"].as_str().unwrap_or_default();
        assert_eq!(details.chars().count(), 4_000);
        assert!(details.ends_with('…'));
    }

    #[test]
    fn a_webhook_test_says_the_endpoints_own_status() {
        assert_eq!(
            webhook_test_answer(true, "Webhook delivered successfully (HTTP 204)."),
            json!({
                "ok": true,
                "responseStatusCode": 204,
                "statusMessage": WEBHOOK_TEST_SENT_MESSAGE,
            })
        );
        assert_eq!(
            webhook_test_answer(
                false,
                "Webhook endpoint returned status 503 after 3 attempts."
            ),
            json!({
                "ok": false,
                "responseStatusCode": 503,
                "statusMessage": "Test webhook dispatch failed (status 503). Check the Webhook Logs for details.",
            })
        );
        assert_eq!(
            webhook_test_answer(false, "The address could not be looked up."),
            json!({
                "ok": false,
                "responseStatusCode": null,
                "statusMessage": "The address could not be looked up.",
            })
        );
    }
}
