//! The settings of the steps that send somebody a message: one that is missing, or can never
//! work, stops the run and is named as the form names it; what becomes of a message takes the
//! step's Error output.

use super::*;
use ou_notifications::messaging_push::TelegramClient;

const TEAMS_STEP: &str = "microsoft-teams-send-message-to-channel";
const DISCORD_STEP: &str = "discord-send-message-to-channel";
const TELEGRAM_STEP: &str = "telegram-send-message-to-chat";
const EMAIL_STEP: &str = "send-email";

/// What a webhook's URL and a bot's token hold that no run may keep.
const SECRET: &str = "AbCdEfGh0123456789";

/// The settings of a step that could send its message.
fn settings_of(component_id: &str) -> Value {
    let webhook =
        |base: &str| json!({ "webhook-url": format!("{base}{SECRET}"), "text": "Deploy finished" });
    match component_id {
        SLACK_STEP => webhook("https://hooks.slack.com/services/T0/B0/"),
        TEAMS_STEP => webhook("https://example.webhook.office.com/webhookb2/"),
        DISCORD_STEP => webhook("https://discord.com/api/webhooks/1/"),
        TELEGRAM_STEP => json!({
            "bot-token": format!("123456789:{SECRET}"),
            "chat-id": "-1001",
            "text": "Deploy finished",
        }),
        _ => json!({
            "to": "ann@example.com",
            "from": "alerts@example.com",
            "subject": "Deploy finished",
            "smtp-host": "mail.example.com",
            "smtp-port": 587,
        }),
    }
}

// #18659
#[tokio::test]
async fn a_message_step_that_can_never_work_stops_the_run_and_names_the_setting() -> TestResult {
    let elsewhere = format!("https://example.com/services/{SECRET}");
    let no_token = format!("123456789/{SECRET}");
    for (component_id, setting, value, reason) in [
        (SLACK_STEP, "text", "", "Message Text is required for Send Message to Slack."),
        (SLACK_STEP, "webhook-url", "", "Provide either a Connected Slack Channel or a Slack Incoming Webhook URL."),
        (SLACK_STEP, "webhook-url", elsewhere.as_str(), "Slack Incoming Webhook URL must start with https://hooks.slack.com/services/"),
        (TEAMS_STEP, "text", "", "Message Text is required for Send Message to Teams."),
        (TEAMS_STEP, "webhook-url", "", "Provide either a Connected Teams Channel or a Teams Incoming Webhook URL."),
        (TEAMS_STEP, "webhook-url", elsewhere.as_str(), "Teams Incoming Webhook URL must be an https URL on office.com, office365.com, logic.azure.com, environment.api.powerplatform.com, logic.azure.us, environment.api.gov.powerplatform.microsoft.us, environment.api.high.powerplatform.microsoft.us or environment.api.appsplatform.us"),
        (DISCORD_STEP, "text", " ", "Message Text is required for Send Message to Discord."),
        (DISCORD_STEP, "webhook-url", "", "Discord Incoming Webhook URL is required for Send Message to Discord."),
        (DISCORD_STEP, "webhook-url", elsewhere.as_str(), "Discord Incoming Webhook URL must start with https://discord.com/api/webhooks/ or https://discordapp.com/api/webhooks/"),
        (TELEGRAM_STEP, "bot-token", "", "Telegram Bot Token is required for Send Message to Telegram."),
        (TELEGRAM_STEP, "bot-token", no_token.as_str(), "Telegram Bot Token is not in a valid format. It should look like 123456789:ABCdefGhIJKlmnoPQRstuVWxyz, exactly as BotFather issued it."),
        (TELEGRAM_STEP, "chat-id", "", "Chat ID is required for Send Message to Telegram."),
        (TELEGRAM_STEP, "text", "", "Message Text is required for Send Message to Telegram."),
        (EMAIL_STEP, "to", "", "To Email is required for Send Email."),
        (EMAIL_STEP, "from", "", "From Email is required for Send Email."),
        (EMAIL_STEP, "smtp-host", "", "SMTP HOST is required for Send Email."),
        (EMAIL_STEP, "smtp-port", "", "SMTP Port is required for Send Email."),
        (EMAIL_STEP, "smtp-port", "the usual", "SMTP Port must be a number between 1 and 65535."),
        (EMAIL_STEP, "smtp-port", "99999", "SMTP Port must be a number between 1 and 65535."),
    ] {
        let mut settings = settings_of(component_id);
        settings[setting] = json!(value);
        let backend = LiveIntegrationBackend::new();
        let run = run_step_on(backend, None, component_id, settings).await?;
        let kept = kept_of(&run);
        assert_eq!(run.workflow_status, WorkflowStatus::Error, "{kept}");
        // Its Error output is connected, and still nothing follows it.
        let steps: Vec<_> = run.step_trace.iter().collect();
        let [_, step] = steps[..] else {
            return Err(format!("{component_id} {setting}: {} steps", steps.len()).into());
        };
        assert_eq!(step.error_message.as_deref(), Some(reason), "{kept}");
        assert!(run.logs.contains(reason), "{kept}");
        assert!(!kept.contains(SECRET), "{kept}");
    }
    Ok(())
}

// #18659
#[tokio::test]
async fn what_becomes_of_a_message_takes_the_steps_error_output() -> TestResult {
    let refusal =
        json!({ "ok": false, "error_code": 400, "description": "Bad Request: chat not found" });
    let app = Router::new().fallback(any(move || async move {
        (StatusCode::BAD_REQUEST, Json(refusal))
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let telegram = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());

    for (component_id, changed, reason) in [
        (TELEGRAM_STEP, json!({}), "chat not found"),
        (
            EMAIL_STEP,
            json!({ "smtp-host": "127.0.0.1" }),
            "SMTP server",
        ),
        (
            EMAIL_STEP,
            json!({ "smtp-username": "alerts" }),
            "SMTP Username and SMTP Password must both be provided together.",
        ),
        (
            SLACK_STEP,
            json!({ "channel-name": "#ops" }),
            "Slack is not connected for this project.",
        ),
        (
            TEAMS_STEP,
            json!({ "channel-name": "Ops" }),
            "Microsoft Teams is not connected for this project.",
        ),
    ] {
        let mut settings = settings_of(component_id);
        if let (Some(settings), Value::Object(changed)) = (settings.as_object_mut(), changed) {
            settings.extend(changed);
        }
        let backend = LiveIntegrationBackend::new()
            .with_dns_lookup(Arc::new(Loopback))
            .with_telegram_client(Arc::new(TelegramClient::new(&telegram)));
        let run = run_step_on(backend, None, component_id, settings).await?;
        let kept = kept_of(&run);
        assert_eq!(run.workflow_status, WorkflowStatus::Success, "{kept}");
        let (port, error) = chat_step_of(&run).ok_or("the step is not in the trace")?;
        assert_eq!(port, "error", "{kept}");
        assert!(
            error.as_str().is_some_and(|error| error.contains(reason)),
            "{kept}"
        );
        assert!(run.step_trace.iter().any(|step| step.node_id == "after"));
        assert!(!kept.contains(SECRET), "{kept}");
    }
    Ok(())
}
