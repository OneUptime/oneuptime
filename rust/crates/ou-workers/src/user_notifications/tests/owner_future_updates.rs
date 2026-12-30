//! Owner emails promise future status-change (or status-page announcement) notifications only when
//! that switch is on for the reader on at least one channel (#20898).

use super::super::future_updates::PROMISED_NOTICES;
use super::super::settings_tab::tab_query;
use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Sends one owner email through [`UserNotificationService`] and returns its rendered HTML.
async fn send_owner_email(
    notices: &UserNotificationService,
    sent: &crate::test_helpers::CapturedEmails,
    project_id: Uuid,
    user_id: Uuid,
    trigger_event: &str,
    template: &str,
) -> TestResult<String> {
    let req = SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: trigger_event.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: format!("Owner update ({template})"),
            is_subject_literal: true,
            template_type: Some(template.to_string()),
            ..EmailEnvelope::default()
        },
        sms_message: String::new(),
        call_message: String::new(),
        push_title: String::new(),
        push_body: String::new(),
        push_url: None,
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout::default(),
    };
    let summary = notices
        .send_user_notification_with_options(
            &req,
            &UserNotificationDeliveryOptions {
                at_once: true,
                ..UserNotificationDeliveryOptions::default()
            },
        )
        .await?;
    assert_eq!(summary.succeeded, 1, "{template}: {summary:?}");
    let emails = std::mem::take(&mut *sent.lock().await);
    assert_eq!(emails.len(), 1, "{template}");
    Ok(emails[0].2.clone())
}

#[tokio::test]
async fn owner_emails_say_when_the_promised_status_switch_is_off_and_keep_the_promise_when_on(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_row(&pool, "", "Project", json!({ "name": "Acme" })).await?;
    let project_id = Uuid::parse_str(&project)?;
    let user = seed_row(
        &pool,
        &project,
        "User",
        json!({ "name": "Ada Lovelace", "email": "ada@example.com" }),
    )
    .await?;
    let user_id = Uuid::parse_str(&user)?;
    let team = seed_row(&pool, &project, "Team", json!({ "name": "Platform" })).await?;
    seed_row(
        &pool,
        &project,
        "TeamMember",
        json!({ "teamId": team, "userId": user, "hasAcceptedInvitation": true }),
    )
    .await?;
    seed_row(
        &pool,
        &project,
        "UserEmail",
        json!({
            "userId": user,
            "email": "ada@example.com",
            "verificationCode": "123456",
            "isVerified": true,
        }),
    )
    .await?;

    let (mail, sent) = capture_mail_service(&pool, false);
    let base_url = "https://oneuptime.example.com";
    let notices = UserNotificationService::new(ChannelDispatcher::new(
        pool.clone(),
        Some(mail),
        &EnvSource::new(),
        false,
        base_url,
    ));

    // Seed an email-enabled trigger setting used to deliver each owner email under test.
    let trigger_event = "Send notification when I am added as a owner to the monitor";
    seed_row(
        &pool,
        &project,
        "UserNotificationSetting",
        json!({ "userId": user, "eventType": trigger_event, "alertByEmail": true }),
    )
    .await?;

    // 1. With no future-update setting row at all (default for monitors, maintenance events, AI
    //    agents, and status pages), EVERY one of the 20 owner templates warns that its switch is
    //    off and links directly to the tab holding that switch.
    for (template, promised) in PROMISED_NOTICES {
        let html = send_owner_email(
            &notices,
            &sent,
            project_id,
            user_id,
            trigger_event,
            template,
        )
        .await?;
        assert!(
            !html.contains("You will be notified when"),
            "{template}: must not promise future updates when switch is off: {html}"
        );
        let expected_url = format!(
            "{base_url}/dashboard/{project_id}/user-settings/notification-settings{}",
            tab_query(promised.event_type)
        );
        assert!(
            html.contains(promised.switch_name),
            "{template}: missing switch name {:?}",
            promised.switch_name
        );
        assert!(
            html.contains("is off for you."),
            "{template}: missing off wording"
        );
        assert!(
            html.contains(&format!("href=\"{}\"", expected_url.replace('=', "&#x3D;"))),
            "{template}: expected link to {expected_url}"
        );
        assert!(
            html.contains(promised.reason),
            "{template}: missing reason {:?}",
            promised.reason
        );
    }

    // 2. A row with every standard channel off (and only custom channel on while custom channels
    //    are inactive) still counts as off for Monitor status changed.
    let monitor_status_event =
        "Send monitor status changed notification when I am the owner of the monitor";
    let monitor_setting_id = seed_row(
        &pool,
        &project,
        "UserNotificationSetting",
        json!({
            "userId": user,
            "eventType": monitor_status_event,
            "alertByEmail": false,
            "alertByCustomChannel": true,
        }),
    )
    .await?;
    let html = send_owner_email(
        &notices,
        &sent,
        project_id,
        user_id,
        trigger_event,
        "MonitorOwnerAdded.hbs",
    )
    .await?;
    assert!(
        !html.contains("You will be notified when the status of this monitor changes."),
        "inactive custom channel must not count as on: {html}"
    );
    assert!(html.contains("Monitor status changed"));
    assert!(html.contains("is off for you."));

    // 3. Turning on ANY channel (here SMS alone, with email still off) restores the original
    //    "You will be notified when ..." promise for monitor owner emails.
    sqlx::query(r#"UPDATE "UserNotificationSetting" SET "alertBySMS" = TRUE WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&monitor_setting_id)?)
        .execute(&pool)
        .await?;
    for template in ["MonitorOwnerAdded.hbs", "MonitorOwnerResourceCreated.hbs"] {
        let html = send_owner_email(
            &notices,
            &sent,
            project_id,
            user_id,
            trigger_event,
            template,
        )
        .await?;
        assert!(
            html.contains("You will be notified when the status of this monitor changes."),
            "{template}: expected promise once SMS is on: {html}"
        );
        assert!(
            !html.contains("is off for you."),
            "{template}: unexpected off wording once SMS is on: {html}"
        );
    }

    // 4. Turning on Status page announcement posted restores the announcement sentence in both
    //    status-page owner emails.
    seed_row(
        &pool,
        &project,
        "UserNotificationSetting",
        json!({
            "userId": user,
            "eventType": "Send status page announcement created notification when I am the owner of the status page",
            "alertByEmail": true,
        }),
    )
    .await?;
    for template in [
        "StatusPageOwnerAdded.hbs",
        "StatusPageOwnerResourceCreated.hbs",
    ] {
        let html = send_owner_email(
            &notices,
            &sent,
            project_id,
            user_id,
            trigger_event,
            template,
        )
        .await?;
        assert!(
            html.contains(
                "You will be notified when new announcements are posted on the status page."
            ),
            "{template}: expected announcement promise once on: {html}"
        );
        assert!(!html.contains("is off for you."), "{template}");
    }

    // 5. Incident state changed: on -> original sentence; explicitly turned off -> switch-off
    //    notice linking to the Incidents tab (no ?tab= query).
    let incident_setting_id = seed_row(
        &pool,
        &project,
        "UserNotificationSetting",
        json!({
            "userId": user,
            "eventType": "Send incident state changed notification when I am the owner of the incident",
            "alertByEmail": true,
        }),
    )
    .await?;
    let on_html = send_owner_email(
        &notices,
        &sent,
        project_id,
        user_id,
        trigger_event,
        "IncidentOwnerAdded.hbs",
    )
    .await?;
    assert!(on_html.contains("You will be notified when the status of this incident changes."));
    assert!(!on_html.contains("is off for you."));

    sqlx::query(r#"UPDATE "UserNotificationSetting" SET "alertByEmail" = FALSE WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&incident_setting_id)?)
        .execute(&pool)
        .await?;
    let off_html = send_owner_email(
        &notices,
        &sent,
        project_id,
        user_id,
        trigger_event,
        "IncidentOwnerAdded.hbs",
    )
    .await?;
    assert!(!off_html.contains("You will be notified when the status of this incident changes."));
    assert!(off_html.contains("Incident state changed"));
    assert!(off_html.contains(&format!(
        "href=\"{base_url}/dashboard/{project_id}/user-settings/notification-settings\""
    )));

    Ok(())
}
