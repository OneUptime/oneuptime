//! A message about a record as JSON, for one that waits for its record's Created card in the job
//! queue and is posted from there (Node's `WorkspaceMarkdownNotificationJSON`).

use ou_db_pg::workspace_messaging::{
    LessDescription, SloChanges, WorkspaceButton, WorkspaceChannelToSkip, WorkspaceEventType,
    WorkspaceMention, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceRecord, WorkspaceType,
    WorkspaceUpdateKind,
};
use serde_json::{json, Map, Value};

pub(super) fn kinds_json(kinds: &[WorkspaceUpdateKind]) -> Value {
    Value::Array(kinds.iter().map(|kind| json!(kind.as_str())).collect())
}

/// The kinds [`kinds_json`] wrote.
pub(super) fn kinds_of(json: Option<&Value>) -> Option<Vec<WorkspaceUpdateKind>> {
    let kinds = json?.as_array()?.iter().filter_map(Value::as_str);
    Some(kinds.filter_map(WorkspaceUpdateKind::from_value).collect())
}

fn button_json(button: &WorkspaceButton) -> Value {
    let workspaces: Vec<&str> = button
        .workspaces
        .iter()
        .map(|workspace| workspace.as_str())
        .collect();
    json!({
        "title": button.title,
        "url": button.url,
        "actionId": button.action_id,
        "value": button.value,
        "isPrimary": button.is_primary,
        "workspaces": workspaces,
    })
}

/// The button [`button_json`] wrote; none without its words or what a press asks for.
fn button_of(json: &Value) -> Option<WorkspaceButton> {
    let text = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_string);
    Some(WorkspaceButton {
        title: text("title")?,
        url: text("url"),
        action_id: text("actionId")?,
        value: text("value").unwrap_or_default(),
        is_primary: json.get("isPrimary").and_then(Value::as_bool) == Some(true),
        workspaces: json
            .get("workspaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(WorkspaceType::from_value)
            .collect(),
    })
}

/// The message as it waits: what it says, what it is about, and where it goes.
pub(crate) fn to_json(message: &WorkspaceMessage) -> Value {
    let record = &message.record;
    let mut json = Map::new();
    let mut set = |key: &str, value: Value| {
        json.insert(key.to_string(), value);
    };
    set("projectId", json!(record.project_id));
    set("eventType", json!(record.event_type.as_str()));
    set("recordId", json!(record.id));
    set("markdown", json!(message.markdown));
    if let Some(less) = &message.less_description {
        set(
            "lessDescription",
            json!({ "firstLines": less.first_lines, "none": less.none }),
        );
    }
    if record.slo_changes != SloChanges::default() {
        set(
            "sloChanges",
            json!({
                "policyChanges": record.slo_changes.policy_changes,
                "statusChange": record.slo_changes.status_change,
            }),
        );
    }
    for (key, text) in [
        ("notificationText", &message.notification_text),
        ("authorUserId", &message.author_user_id),
        ("authorApiKeyName", &message.author_api_key_name),
        ("keepPostsAs", &message.keep_posts_as),
    ] {
        if let Some(text) = text {
            set(key, json!(text));
        }
    }
    if !message.markdown_by_workspace_type.is_empty() {
        let by_workspace: Map<String, Value> = message
            .markdown_by_workspace_type
            .iter()
            .map(|(workspace, text)| (workspace.as_str().to_string(), json!(text)))
            .collect();
        set("markdownByWorkspaceType", Value::Object(by_workspace));
    }
    if !message.mentions_by_workspace_type.is_empty() {
        let by_workspace: Map<String, Value> = message
            .mentions_by_workspace_type
            .iter()
            .map(|(workspace, mentions)| {
                let mentions: Vec<Value> = mentions
                    .iter()
                    .map(|mention| {
                        json!({
                            "text": mention.text,
                            "workspaceUserId": mention.workspace_user_id,
                            "name": mention.name,
                        })
                    })
                    .collect();
                (workspace.as_str().to_string(), Value::Array(mentions))
            })
            .collect();
        set("mentionsByWorkspaceType", Value::Object(by_workspace));
    }
    if message
        .blocks
        .contains(&WorkspaceMessageBlocks::CreatedCard)
    {
        set("hasCreatedCard", json!(true));
    }
    // Appended blocks (Markdown, Context, Buttons) in order, preserving exact layout.
    let appended: Vec<Value> = message
        .blocks
        .iter()
        .filter_map(|block| match block {
            WorkspaceMessageBlocks::Buttons(buttons) => Some(json!({
                "kind": "buttons",
                "buttons": buttons.iter().map(button_json).collect::<Vec<_>>(),
            })),
            WorkspaceMessageBlocks::Markdown { text, workspaces } => Some(json!({
                "kind": "markdown",
                "text": text,
                "workspaces": workspaces.iter().map(|w| w.as_str()).collect::<Vec<_>>(),
            })),
            WorkspaceMessageBlocks::Context { text, workspaces } => Some(json!({
                "kind": "context",
                "text": text,
                "workspaces": workspaces.iter().map(|w| w.as_str()).collect::<Vec<_>>(),
            })),
            // The Created card is kept as `hasCreatedCard`.
            _ => None,
        })
        .collect();
    if !appended.is_empty() {
        set("appendedBlocks", Value::Array(appended));
    }
    if let Some(channel) = &message.except_channel {
        set(
            "exceptChannel",
            json!({
                "workspaceType": channel.workspace_type.as_str(),
                "channelId": channel.channel_id,
            }),
        );
    }
    for (key, kinds) in [
        ("updateKinds", &message.update_kinds),
        ("alsoWantedUpdateKinds", &message.also_wanted_update_kinds),
        ("notWantedUpdateKinds", &message.not_wanted_update_kinds),
    ] {
        if let Some(kinds) = kinds {
            set(key, kinds_json(kinds));
        }
    }
    if let Some(mentioning) = message.mentioning {
        set("mentioning", json!(mentioning));
    }
    for (key, is_on) in [
        ("onlyRecordChannels", message.only_record_channels),
        ("announcesRecord", message.announces_record),
        ("broadcastInThread", message.broadcast_in_thread),
    ] {
        if is_on {
            set(key, json!(true));
        }
    }
    if let Some(facts) = &message.created_card_facts {
        set("createdCardFacts", json!(facts));
    }
    Value::Object(json)
}

/// The message [`to_json`] wrote; none when it does not say what to post, or about what.
pub(crate) fn from_json(json: &Value) -> Option<WorkspaceMessage> {
    let text = |key: &str| {
        json.get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let workspace = |value: &str| WorkspaceType::from_value(value);
    let is_on = |key: &str| json.get(key).and_then(Value::as_bool) == Some(true);
    let kinds = |key: &str| kinds_of(json.get(key));
    let strings = |value: Option<&Value>| {
        value.and_then(Value::as_array).map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
    };
    let mut record = WorkspaceRecord::new(
        text("projectId")?,
        WorkspaceEventType::from_value(&text("eventType")?)?,
        text("recordId")?,
    );
    if let Some(changes) = json.get("sloChanges") {
        record = record.with_slo_changes(SloChanges {
            policy_changes: strings(changes.get("policyChanges")).unwrap_or_default(),
            status_change: changes
                .get("statusChange")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
    // Empty for one that is all buttons.
    let markdown = json.get("markdown")?.as_str()?;
    let mut message = WorkspaceMessage::new(record, markdown);
    message.less_description = json.get("lessDescription").and_then(|less| {
        let part = |key: &str| less.get(key).and_then(Value::as_str).map(str::to_string);
        Some(LessDescription {
            first_lines: part("firstLines")?,
            none: part("none")?,
        })
    });
    message.notification_text = text("notificationText");
    message.author_user_id = text("authorUserId");
    message.author_api_key_name = text("authorApiKeyName");
    message.keep_posts_as = text("keepPostsAs");
    for (name, own) in json
        .get("markdownByWorkspaceType")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let (Some(workspace), Some(own)) = (workspace(name), own.as_str()) {
            message
                .markdown_by_workspace_type
                .push((workspace, own.to_string()));
        }
    }
    for (name, mentions) in json
        .get("mentionsByWorkspaceType")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let mentions: Vec<WorkspaceMention> = mentions
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|mention| {
                let part = |key: &str| mention.get(key).and_then(Value::as_str);
                Some(WorkspaceMention {
                    text: part("text")?.to_string(),
                    workspace_user_id: part("workspaceUserId")?.to_string(),
                    name: part("name").unwrap_or_default().to_string(),
                })
            })
            .collect();
        if let Some(workspace) = workspace(name) {
            message
                .mentions_by_workspace_type
                .push((workspace, mentions));
        }
    }
    if is_on("hasCreatedCard") {
        message.blocks.push(WorkspaceMessageBlocks::CreatedCard);
    }
    if let Some(appended) = json.get("appendedBlocks").and_then(Value::as_array) {
        for block in appended {
            let kind = block.get("kind").and_then(Value::as_str).unwrap_or("");
            let workspaces = |b: &Value| -> Vec<WorkspaceType> {
                b.get("workspaces")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(WorkspaceType::from_value)
                    .collect()
            };
            match kind {
                "buttons" => {
                    let buttons: Vec<WorkspaceButton> = block
                        .get("buttons")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(button_of)
                        .collect();
                    if !buttons.is_empty() {
                        message
                            .blocks
                            .push(WorkspaceMessageBlocks::Buttons(buttons));
                    }
                }
                "markdown" => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        message.blocks.push(WorkspaceMessageBlocks::Markdown {
                            text: text.to_string(),
                            workspaces: workspaces(block),
                        });
                    }
                }
                "context" => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        message.blocks.push(WorkspaceMessageBlocks::Context {
                            text: text.to_string(),
                            workspaces: workspaces(block),
                        });
                    }
                }
                _ => {}
            }
        }
    } else {
        for row in json
            .get("buttonRows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let buttons: Vec<WorkspaceButton> = row
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(button_of)
                .collect();
            if !buttons.is_empty() {
                message
                    .blocks
                    .push(WorkspaceMessageBlocks::Buttons(buttons));
            }
        }
    }
    message.except_channel = json.get("exceptChannel").and_then(|channel| {
        let part = |key: &str| channel.get(key).and_then(Value::as_str);
        Some(WorkspaceChannelToSkip {
            workspace_type: workspace(part("workspaceType")?)?,
            channel_id: part("channelId")?.to_string(),
        })
    });
    message.update_kinds = kinds("updateKinds");
    message.also_wanted_update_kinds = kinds("alsoWantedUpdateKinds");
    message.not_wanted_update_kinds = kinds("notWantedUpdateKinds");
    message.mentioning = json.get("mentioning").and_then(Value::as_bool);
    message.only_record_channels = is_on("onlyRecordChannels");
    message.announces_record = is_on("announcesRecord");
    message.broadcast_in_thread = is_on("broadcastInThread");
    message.created_card_facts = strings(json.get("createdCardFacts"));
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_waited_is_the_message_that_was_made() {
        let plain = WorkspaceMessage::new(
            WorkspaceRecord::new("p", WorkspaceEventType::Alert, "a"),
            "👤 Added **Ana** as the owner.",
        );
        assert_eq!(from_json(&to_json(&plain)), Some(plain.clone()));

        let mut full = plain;
        full.record = full.record.with_slo_changes(SloChanges {
            policy_changes: vec!["Entered a tier".to_string()],
            status_change: Some("Became At Risk".to_string()),
        });
        full.less_description = Some(LessDescription {
            first_lines: "Down…".to_string(),
            none: String::new(),
        });
        full.notification_text = Some("Ana owns it".to_string());
        full.author_user_id = Some("u1".to_string());
        full.author_api_key_name = Some("Jira".to_string());
        full.keep_posts_as = Some("key".to_string());
        full.markdown_by_workspace_type = vec![(WorkspaceType::Slack, "<@U1>".to_string())];
        full.mentions_by_workspace_type = vec![(
            WorkspaceType::Slack,
            vec![WorkspaceMention {
                text: "<@U1>".to_string(),
                workspace_user_id: "U1".to_string(),
                name: "Ana".to_string(),
            }],
        )];
        full.blocks = vec![
            WorkspaceMessageBlocks::CreatedCard,
            WorkspaceMessageBlocks::Buttons(vec![
                WorkspaceButton {
                    title: "📞 Join call".to_string(),
                    url: Some("https://zoom.us/j/1".to_string()),
                    action_id: "JoinVideoCall".to_string(),
                    value: String::new(),
                    is_primary: true,
                    workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
                },
                WorkspaceButton {
                    title: "📄 Add Note".to_string(),
                    url: None,
                    action_id: "AddIncidentNote".to_string(),
                    value: "i1".to_string(),
                    is_primary: false,
                    workspaces: vec![WorkspaceType::Slack],
                },
            ]),
        ];
        full.except_channel = Some(WorkspaceChannelToSkip {
            workspace_type: WorkspaceType::MicrosoftTeams,
            channel_id: "19:x".to_string(),
        });
        full.update_kinds = Some(vec![WorkspaceUpdateKind::Owners]);
        full.also_wanted_update_kinds = Some(Vec::new());
        full.not_wanted_update_kinds = Some(vec![WorkspaceUpdateKind::Ai]);
        full.mentioning = Some(false);
        full.only_record_channels = true;
        full.announces_record = true;
        full.broadcast_in_thread = true;
        full.created_card_facts = Some(vec!["OwnerUser:u1".to_string()]);
        assert_eq!(from_json(&to_json(&full)), Some(full));

        for broken in [
            json!({}),
            json!({ "projectId": "p", "eventType": "Alert", "recordId": "a" }),
            json!({ "projectId": "p", "eventType": "Nothing", "recordId": "a", "markdown": "x" }),
        ] {
            assert_eq!(from_json(&broken), None, "{broken}");
        }
    }
}
