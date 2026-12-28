//! What a direct message in Slack, Microsoft Teams or Mattermost says of a record: its title as it
//! was typed, a link to the record that no title can change, and on a phone its first line in words
//! (#17804, #20916).

use super::workspace_dm_refusals::{OnCall, ACCOUNT, BOT_TOKEN};
use crate::test_helpers::seed_row;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_INCIDENT_CREATED_OWNER,
};
use ou_http_kit::testing::TestError;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};

type TestResult = Result<(), TestError>;

/// A title that somebody typed into a public form.
const TITLE: &str = "db_main_1 is *slow*, [see here](https://example.com/x) <!channel>";

/// Where the notice's push leads.
const PAGE: &str = "https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&n=(1)";

#[tokio::test]
async fn a_title_reads_in_a_direct_message_as_it_was_typed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let project = on_call.project.to_string();
    // Only somebody who is in the project is told anything.
    let team = seed_row(&pool, &project, "Team", json!({ "name": "SRE" })).await?;
    let member = json!({ "teamId": team, "userId": on_call.person, "hasAcceptedInvitation": true });
    seed_row(&pool, &project, "TeamMember", member).await?;
    for (table, account) in [
        ("UserSlack", "slackUserId"),
        ("UserMicrosoftTeams", "microsoftTeamsUserId"),
        ("UserMattermost", "mattermostUserId"),
    ] {
        let row = json!({ "userId": on_call.person, account: ACCOUNT, "isVerified": true });
        seed_row(&pool, &project, table, row).await?;
    }
    let settings = json!({
        "userId": on_call.person, "eventType": EVENT_INCIDENT_CREATED_OWNER,
        "alertBySlack": true, "alertByMicrosoftTeams": true, "alertByMattermost": true,
    });
    seed_row(&pool, &project, "UserNotificationSetting", settings).await?;

    let notice = SendUserNotificationRequest {
        project_id: on_call.project,
        user_id: on_call.person,
        event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
        channels: NotificationChannelsScope::ChatOnly,
        email_envelope: EmailEnvelope {
            subject: format!("[Incident] {TITLE}"),
            is_subject_literal: true,
            template_type: None,
            vars: Map::new(),
            body: None,
            language: None,
        },
        sms_message: format!("OneUptime: {TITLE} was created."),
        call_message: String::new(),
        push_title: format!("New: {TITLE}"),
        push_body: String::new(),
        push_url: Some(PAGE.to_string()),
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(on_call.project),
            user_id: Some(on_call.person),
            ..NotificationAbout::default()
        },
    };
    let service = UserNotificationService::new(on_call.dispatcher(&on_call.chat.url));
    let here = &on_call.chat.url;
    let teams = json!({ "serviceUrl": here, "tenantId": "tenant-1" });
    let mattermost = json!({ "serverUrl": here, "accessToken": BOT_TOKEN }).to_string();
    // A project is connected to one of them at a time here, so each notice reaches one chat.
    for (workspace, token, misc_data) in [
        ("Slack", BOT_TOKEN, json!({})),
        ("MicrosoftTeams", BOT_TOKEN, teams),
        ("Mattermost", &mattermost, json!({ "botUserId": "bot-1" })),
    ] {
        on_call.connects(workspace, token, misc_data).await?;
        service.send_user_notification(&notice).await?;
    }
    let posted = |path: &str| -> Result<Value, TestError> {
        let mut taken = on_call.chat.taken(path);
        assert_eq!(taken.len(), 1, "{path}");
        Ok(taken.pop().ok_or("a message")?)
    };

    // Markdown has a backslash before a character that would mean something, and a mention is
    // broken by a character that nobody sees.
    let title =
        "db_main_1 is \\*slow\\*, \\[see here\\](https://example.com/x) \\<\u{2060}!channel>";
    let link = "[View in OneUptime](https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&n=%281%29)";
    let markdown =
        format!("🔔 **\\[Incident\\] {title}**\n\nOneUptime: {title} was created.\n\n{link}");
    let message = posted("/api/v4/posts")?;
    assert_eq!(message["message"], json!(markdown));

    let card = posted("/v3/conversations/dm-1/activities")?;
    let body = &card["attachments"][0]["content"]["body"];
    assert_eq!(body[0]["text"], json!(format!("New: {title}")));
    assert_eq!(body[1]["text"], json!(markdown));

    // Slack's own text knows no backslash, and writes `&`, `<` and `>` as HTML does.
    let title = "db_main_1 is *slow*, [see here](https://example.com/x) &lt;\u{2060}!channel&gt;";
    let link = "<https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&amp;n=%281%29|View in OneUptime>";
    let message = posted("/chat.postMessage")?;
    assert_eq!(
        message["blocks"][0]["text"]["text"],
        json!(format!(
            "🔔 *[Incident] {title}*\n\nOneUptime: {title} was created.\n\n{link}"
        ))
    );
    assert_eq!(message["text"], json!(format!("🔔 [Incident] {title}")));
    Ok(())
}
