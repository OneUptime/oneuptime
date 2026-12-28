//! What reaches the subscribers of a page when something on the way is away or broken, and what
//! the notification and the feed then say.

use super::subscribed::{merged, waiting, Subscribed, TestResult};
use super::*;
use crate::executors::status_page_subscribers::delivery_record::{
    Channel, DeliveryRecord, Outcome, PageDelivery, PassedOver, Settlement,
};
use crate::executors::status_page_subscribers::feed_text::{
    write_feed_entry, write_reminder_entry,
};
use crate::executors::status_page_subscribers::SubscriberNotificationJobKind as Kind;
use crate::test_helpers::{answered, Endpoint};
use crate::user_notifications::ChannelDispatcher;
use axum::http::HeaderValue;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use std::collections::BTreeSet;
use std::time::Duration;

/// Sends the notification `kind` about the row `id`, its Slack and Microsoft Teams messages to
/// whatever address a subscriber gave.
pub(super) async fn sent(
    shop: &Subscribed,
    kind: Kind,
    id: Uuid,
    with: impl FnOnce(&mut EventNotificationPayload),
) -> TestResult<DeliveryRecord> {
    let payload = load_event_payload(&shop.pool, kind, id, shop.project, Utc::now()).await?;
    let mut payload = payload.ok_or("nothing to tell")?;
    with(&mut payload);
    let prepared = prepare_send(&shop.deps, kind, &payload).await?;
    let chats = ChatClients {
        slack: SlackClient::new("http://127.0.0.1:9", false),
        teams: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false),
    };
    let deadline = JobDeadline::none();
    let dispatcher = ChannelDispatcher::from_executor_deps(&shop.deps);
    let sent = deliver_event_to_subscribers(
        &shop.deps,
        &dispatcher,
        kind,
        &payload,
        &prepared,
        chats,
        &deadline,
    );
    Ok(sent.await)
}

/// The addresses of a subscriber's services, by the column that holds them.
const SERVICES: [(&str, &str); 3] = [
    ("subscriberWebhook", "webhook"),
    ("slackIncomingWebhookUrl", "slack"),
    ("microsoftTeamsIncomingWebhookUrl", "teams"),
];

/// #17076: an endpoint that restarts, or that is behind a proxy which does, misses nothing.
#[tokio::test]
async fn a_webhook_slack_and_teams_that_are_away_for_five_seconds_are_told() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let incident = shop.incident(json!({})).await?;
    let maintenance = shop.maintenance(json!({})).await?;
    let announcement = shop.announcement(json!({})).await?;
    let endpoint = Endpoint::away_for(Duration::from_secs(5)).await?;
    for (column, path) in SERVICES {
        let address = json!({ column: format!("{}/{path}", endpoint.url) });
        shop.subscriber(address, true).await?;
    }
    let (incident, maintenance, announcement) = tokio::join!(
        sent(&shop, Kind::IncidentCreated, incident, |_| ()),
        sent(
            &shop,
            Kind::ScheduledMaintenanceCreated,
            maintenance,
            |_| ()
        ),
        sent(&shop, Kind::AnnouncementCreated, announcement, |_| ()),
    );
    for record in [incident?, maintenance?, announcement?] {
        assert_eq!(record.settlement(), Settlement::Sent, "{record:?}");
    }
    let webhooks = endpoint.taken("/webhook");
    let events: BTreeSet<&str> = webhooks
        .iter()
        .filter_map(|body| body["eventType"].as_str())
        .collect();
    let expected = [
        "AnnouncementCreated",
        "IncidentCreated",
        "ScheduledMaintenanceCreated",
    ];
    assert_eq!(events, BTreeSet::from(expected));
    assert_eq!(webhooks.len(), 3);
    for chat in ["/slack", "/teams"] {
        let told = endpoint.taken(chat);
        assert_eq!(told.len(), 3, "{chat}");
        for title in ["Checkout is down", "New database", "We have moved"] {
            let is_told = told.iter().any(|body| body.to_string().contains(title));
            assert!(is_told, "{chat}, {title}: {told:?}");
        }
    }
    Ok(())
}

/// #17076: a service that says when it can take the message is asked then, not before: three
/// seconds are more than OneUptime waits of itself before it asks for the second time.
#[tokio::test]
async fn a_webhook_slack_and_teams_are_asked_again_when_they_say() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let endpoint = Endpoint::answering(|_, before| {
        let mut response = answered(if before == 0 { 429 } else { 200 });
        let headers = response.headers_mut();
        headers.insert("retry-after", HeaderValue::from_static("3"));
        response
    })
    .await?;
    for (column, path) in SERVICES {
        let address = json!({ column: format!("{}/{path}", endpoint.url) });
        shop.subscriber(address, true).await?;
    }
    let incident = shop.incident(json!({})).await?;
    let record = sent(&shop, Kind::IncidentCreated, incident, |_| ()).await?;
    assert_eq!(record.settlement(), Settlement::Sent, "{record:?}");
    let asked = endpoint.asked();
    for (_, path) in SERVICES {
        let path = format!("/{path}");
        let times: Vec<_> = asked.iter().filter(|asked| asked.path == path).collect();
        let [first, second] = times.as_slice() else {
            return Err(format!("{path}: {times:?}").into());
        };
        let pause = second.at - first.at;
        assert!(pause >= Duration::from_secs(3), "{path}: {pause:?}");
    }
    Ok(())
}

/// #17076: the retries of one subscriber are nobody else's: the others are all told while the one
/// that is away is still tried.
#[tokio::test]
async fn an_endpoint_that_stays_away_holds_nobody_back() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let endpoint =
        Endpoint::answering(|path, _| answered(if path == "/away" { 503 } else { 200 })).await?;
    let paths = (1..20).map(|number| number.to_string());
    for path in paths.chain(["away".to_string()]) {
        let address = json!({ "subscriberWebhook": format!("{}/{path}", endpoint.url) });
        shop.subscriber(address, true).await?;
    }
    let incident = shop.incident(waiting(Kind::IncidentCreated)).await?;
    shop.told_by(Kind::IncidentCreated).await?;

    let (told, away): (Vec<_>, Vec<_>) = endpoint
        .asked()
        .into_iter()
        .partition(|asked| asked.status.is_success());
    assert_eq!((told.len(), away.len()), (19, 4));
    let last_try = away.last().ok_or("never tried")?.at;
    assert!(told.iter().all(|asked| asked.at < last_try));

    // The webhook and the email of the fixture's own subscribers are among them.
    let (status, message) = shop.ended(Kind::IncidentCreated, incident).await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        message.as_deref(),
        Some(
            "Not every subscriber was sent this notification: 1 of 22 messages failed. Shop \
             status: 1 email, 20 webhook sent; 1 webhook failed. Retry sends it only to the \
             subscribers who were not sent it yet."
        )
    );
    Ok(())
}

/// #17082: two resources of one name are told apart by their groups, in the page's own order.
#[tokio::test]
async fn resources_are_named_by_their_groups_on_every_channel() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let endpoint = Endpoint::answering(|_, _| answered(200)).await?;
    let slack = json!({ "slackIncomingWebhookUrl": format!("{}/slack", endpoint.url) });
    shop.subscriber(slack, true).await?;

    let status = json!({ "name": "Online", "color": "#10b981", "priority": 2 });
    let status = shop.row("MonitorStatus", status).await?;
    let mut monitors = Vec::new();
    for name in ["eu-api", "eu-db", "us-api", "web-1"] {
        let monitor =
            json!({ "name": name, "monitorType": "Website", "currentMonitorStatusId": status });
        monitors.push(shop.row("Monitor", monitor).await?);
    }
    let group =
        |name: &str, order: i32| json!({ "statusPageId": shop.page, "name": name, "order": order });
    let us = shop.row("StatusPageGroup", group("US", 2)).await?;
    let core = shop.row("StatusPageGroup", group("Core", 1)).await?;
    let web = shop.row("MonitorGroup", json!({ "name": "Web" })).await?;
    let member = json!({ "monitorGroupId": web, "monitorId": monitors[3] });
    shop.row("MonitorGroupResource", member).await?;
    for (name, group, order, on) in [
        ("Database", Some(core), 2, ("monitorId", monitors[1])),
        ("API", Some(us), 1, ("monitorId", monitors[2])),
        ("Website", None, 5, ("monitorGroupId", web)),
        ("API", Some(core), 1, ("monitorId", monitors[0])),
    ] {
        let resource = json!({
            "statusPageId": shop.page,
            "displayName": name,
            "statusPageGroupId": group,
            "order": order,
            on.0: on.1,
        });
        shop.row("StatusPageResource", resource).await?;
    }

    let incident = shop.incident_on_no_monitor(json!({})).await?;
    for monitor in &monitors {
        let on = json!({ "incidentId": incident, "monitorId": monitor });
        shop.link("IncidentMonitor", on).await?;
    }
    let record = sent(&shop, Kind::IncidentCreated, incident, |_| ()).await?;
    assert_eq!(record.settlement(), Settlement::Sent, "{record:?}");

    let named = "Core: API, Database; US: API; Website";
    let webhook = shop.webhooks().await;
    assert_eq!(webhook[0]["data"]["resourcesAffected"], named);
    let slack = endpoint.taken("/slack");
    let line = format!("*Resources Affected:* {named}\\n");
    assert!(slack[0].to_string().contains(&line), "{slack:?}");
    let (_, _, html) = shop.emails.lock().await.remove(0);
    let lines = "Core: API, Database<br/>US: API<br/>Website";
    assert!(html.contains(lines), "{html}");
    Ok(())
}

/// A mail server of the page's own, with `from` as its sender.
pub(super) async fn page_has_its_own_mail_server(
    shop: &Subscribed,
    from: &str,
) -> TestResult<Uuid> {
    let server = json!({
        "name": "Ours",
        "hostname": "smtp.example.com",
        "port": 587,
        "authType": "None",
        "fromEmail": from,
        "fromName": "Shop status",
    });
    let server = shop.row("ProjectSMTPConfig", server).await?;
    sqlx::query(r#"UPDATE "StatusPage" SET "smtpConfigId" = $2 WHERE "_id" = $1"#)
        .bind(shop.page)
        .bind(server)
        .execute(&shop.pool)
        .await?;
    Ok(server)
}

/// #17205: the subscribers of a page with its own mail server know its sender. When the server
/// cannot be used they are sent no email from another one, and the notification says why.
#[tokio::test]
async fn an_own_mail_server_without_a_sender_sends_no_email_and_says_why() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let server = page_has_its_own_mail_server(&shop, "").await?;
    let incident = shop.incident(waiting(Kind::IncidentCreated)).await?;
    assert_eq!(shop.told_by(Kind::IncidentCreated).await?.len(), 1);
    assert!(shop.emailed().await.is_empty());
    let (status, message) = shop.ended(Kind::IncidentCreated, incident).await?;
    let message = message.unwrap_or_default();
    let said = "Shop status: 1 webhook sent; 1 email failed. Its own mail server cannot be used: \
                Project SMTP config from email is not set.";
    assert_eq!(status, "Failed");
    assert!(message.contains(said), "{message}");
    let (_, more) = shop.feed("IncidentFeed").await?.remove(0);
    let said = said.replace("Shop status:", "**Shop status**:");
    assert!(more.contains(&said), "{more}");

    // With a sender, Retry sends it.
    for (sql, id) in [
        (
            r#"UPDATE "ProjectSMTPConfig" SET "fromEmail" = 'status@example.com' WHERE "_id" = $1"#,
            server,
        ),
        (
            r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'Pending'
               WHERE "_id" = $1"#,
            incident,
        ),
    ] {
        sqlx::query(sql).bind(id).execute(&shop.pool).await?;
    }
    shop.told_by(Kind::IncidentCreated).await?;
    let subject = "[Incident] Checkout is down".to_string();
    let reader = "reader@example.com".to_string();
    assert_eq!(shop.emailed().await, [(reader, subject)]);
    let (status, message) = shop.ended(Kind::IncidentCreated, incident).await?;
    let all = "Notifications sent successfully to all subscribers. Shop status: 1 email, 1 \
               webhook sent.";
    assert_eq!(
        (status.as_str(), message.as_deref()),
        ("Success", Some(all))
    );
    Ok(())
}

/// #17205: a page's mail server, template or domain that the database does not give now is read
/// again by the next run. Until then nobody is sent anything, least of all OneUptime's own text
/// from its own server with the wrong links.
#[tokio::test]
async fn what_cannot_be_read_now_is_waited_for() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    page_has_its_own_mail_server(&shop, "status@example.com").await?;
    let template = json!({
        "templateName": "New incident",
        "eventType": "Subscriber Incident Created",
        "notificationMethod": "Email",
        "emailSubject": "Our own words: {{incidentTitle}}",
        "templateBody": "<p>{{detailsUrl}}</p>",
    });
    let template = shop
        .row("StatusPageSubscriberNotificationTemplate", template)
        .await?;
    let linked = json!({
        "statusPageId": shop.page,
        "statusPageSubscriberNotificationTemplateId": template,
    });
    let link = "StatusPageSubscriberNotificationTemplateStatusPage";
    shop.row(link, linked).await?;
    let domain =
        json!({ "domain": "shop.example", "domainVerificationText": "v", "isVerified": true });
    let domain = shop.row("Domain", domain).await?;
    let domain = json!({
        "statusPageId": shop.page,
        "domainId": domain,
        "subdomain": "status",
        "fullDomain": "status.shop.example",
        "cnameVerificationToken": "c",
        "isCnameVerified": true,
        "isSslProvisioned": true,
    });
    shop.row("StatusPageDomain", domain).await?;

    let kind = Kind::IncidentCreated;
    for table in [
        "ProjectSMTPConfig",
        "StatusPageSubscriberNotificationTemplate",
        "StatusPageDomain",
        "StatusPageGroup",
    ] {
        let incident = shop.incident(waiting(kind)).await?;
        let renamed = |from: &str, to: &str| format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        for (from, to, is_there) in [(table, "Away", false), ("Away", table, true)] {
            sqlx::query(sqlx::AssertSqlSafe(renamed(from, to)))
                .execute(&shop.pool)
                .await?;
            let ran = run_subscriber_notification_job(&shop.deps, &JobDeadline::none(), kind).await;
            assert_eq!(ran.is_ok(), is_there, "{table}");
            let (status, _) = shop.ended(kind, incident).await?;
            let expected = if is_there { "Success" } else { "Pending" };
            assert_eq!(status, expected, "{table}");
            let emails = std::mem::take(&mut *shop.emails.lock().await);
            let webhooks = shop.webhooks().await;
            assert_eq!(emails.len(), usize::from(is_there), "{table}");
            assert_eq!(webhooks.len(), usize::from(is_there), "{table}");
            for (_, subject, html) in emails {
                assert_eq!(subject, "Our own words: Checkout is down");
                let details = format!("https://status.shop.example/incidents/{incident}");
                assert!(html.contains(&details), "{html}");
            }
        }
    }
    Ok(())
}

/// An incident that is limited to pages tells each address once across them. One whose email
/// failed on the first page is told by the next.
#[tokio::test]
async fn an_address_is_told_by_the_first_page_that_can() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    page_has_its_own_mail_server(&shop, "").await?;
    let limited = json!({ "isScopedToStatusPages": true });
    let incident = merged(waiting(Kind::IncidentCreated), limited);
    let incident = shop.incident(incident).await?;
    let limited = json!({ "incidentId": incident, "statusPageId": shop.page });
    shop.link("IncidentStatusPage", limited).await?;
    // Told in the order of their names, "Shop status" before them.
    for name in ["Site 2", "Site 3"] {
        let page = json!({ "name": name, "isPublicStatusPage": true });
        let page = shop.row("StatusPage", page).await?;
        let resource = json!({ "statusPageId": page, "monitorId": shop.monitor, "displayName": "Checkout", "order": 1 });
        shop.row("StatusPageResource", resource).await?;
        let limited = json!({ "incidentId": incident, "statusPageId": page });
        shop.link("IncidentStatusPage", limited).await?;
        let reader = json!({ "statusPageId": page, "subscriberEmail": " Reader@Example.com" });
        shop.subscriber(reader, true).await?;
    }
    shop.told_by(Kind::IncidentCreated).await?;
    assert_eq!(shop.emailed().await.len(), 1);
    let (_, more) = shop.feed("IncidentFeed").await?.remove(0);
    for line in [
        "- **Site 2**: 1 email sent. Subject:",
        "- **Site 3**: nothing sent. Not sent again to 1 email address already sent it through \
         another status page.",
        "Email and SMS were sent once per address across these status pages",
    ] {
        assert!(more.contains(line), "{more}");
    }
    Ok(())
}

/// The values of an incident's custom fields leave with OneUptime's own messages when the
/// project included the field, and with a page's template that places it. The feed names those
/// that did.
#[tokio::test]
async fn the_record_names_the_custom_fields_that_went_out() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let endpoint = Endpoint::answering(|_, _| answered(200)).await?;
    let slack = json!({ "slackIncomingWebhookUrl": format!("{}/slack", endpoint.url) });
    shop.subscriber(slack, true).await?;
    let template = json!({
        "templateName": "New incident",
        "eventType": "Subscriber Incident Created",
        "notificationMethod": "Slack",
        "templateBody": "In {{incident.customFields.region}}",
    });
    let template = shop
        .row("StatusPageSubscriberNotificationTemplate", template)
        .await?;
    let linked = json!({
        "statusPageId": shop.page,
        "statusPageSubscriberNotificationTemplateId": template,
    });
    let link = "StatusPageSubscriberNotificationTemplateStatusPage";
    shop.row(link, linked).await?;

    let field = |name: &str, is_included: bool| IncidentCustomField {
        name: name.to_string(),
        variable_key: Some(name.to_lowercase()),
        field_type: Some("Text".to_string()),
        is_included,
        value: Some(json!(format!("{name} *one*"))),
    };
    let fields = [
        field("Region", false),
        field("Team", true),
        field("Cause", false),
    ];
    let incident = shop.incident(json!({})).await?;
    let record = sent(&shop, Kind::IncidentCreated, incident, |payload| {
        payload.incident_custom_fields = IncidentCustomFields(fields.to_vec());
    });
    let named = record.await?.custom_fields_sent.into_string();
    assert_eq!(
        named,
        "**Custom fields sent:**\n\n- **Region:** Region \\*one\\*\n- **Team:** Team \\*one\\*"
    );
    let slack = endpoint.taken("/slack");
    assert!(
        slack[0].to_string().contains("In Region _one_"),
        "{slack:?}"
    );
    Ok(())
}

/// #17816: a picture in a rich text field is the project's alone until a message carries the field.
/// When the message arrives, anybody can load the picture.
#[tokio::test]
async fn the_pictures_of_a_message_can_be_loaded_when_it_arrives() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let project = shop.project.to_string();
    let other = json!({ "name": "Other" });
    let other = seed_row(&shop.pool, "", "Project", other).await?;
    for (picture, project) in [
        ("included", &project),
        ("placed", &project),
        ("not-sent", &project),
        ("of-another", &other),
    ] {
        let file = json!({
            "name": "chart.png",
            "fileType": "image/png",
            "file": "\\x89504e47",
            "imageAccessToken": format!("{picture}-0123456789ab"),
            "isPublic": false,
        });
        seed_row(&shop.pool, project, "File", file).await?;
    }
    let shows = |picture: &str| {
        format!("![chart](https://oneuptime.example.com/file/image/access-token/{picture}-0123456789ab)")
    };
    for (name, is_included) in [("Cause", true), ("Impact", false), ("Internal", false)] {
        let field = json!({
            "name": name,
            "variableKey": name.to_lowercase(),
            "customFieldType": "Markdown",
            "includeInSubscriberNotifications": is_included,
        });
        shop.row("IncidentCustomField", field).await?;
    }
    // The page's Slack messages place a field of their own. So would its emails, but it has no
    // mail server of its own to send them through.
    for (method, places) in [("Slack", "impact"), ("Email", "internal")] {
        let template = json!({
            "templateName": method,
            "eventType": "Subscriber Incident Created",
            "notificationMethod": method,
            "emailSubject": "Down",
            "templateBody": format!("Look: {{{{incident.customFields.{places}}}}}"),
        });
        let template = shop
            .row("StatusPageSubscriberNotificationTemplate", template)
            .await?;
        let linked = json!({
            "statusPageId": shop.page,
            "statusPageSubscriberNotificationTemplateId": template,
        });
        let link = "StatusPageSubscriberNotificationTemplateStatusPage";
        shop.row(link, linked).await?;
    }
    for (column, picture) in [
        ("subscriberWebhook", "included"),
        ("slackIncomingWebhookUrl", "placed"),
    ] {
        let is_public = format!(
            r#"SELECT "isPublic" FROM "File" WHERE "imageAccessToken" = '{picture}-0123456789ab'"#
        );
        shop.subscriber_that_asks(column, is_public).await?;
    }
    let cause = [shows("included"), shows("of-another")].join(" ");
    let fields = json!({
        "Cause": cause,
        "Impact": shows("placed"),
        "Internal": shows("not-sent"),
    });
    let incident = shop.incident(json!({ "customFields": fields })).await?;

    let record = sent(&shop, Kind::IncidentCreated, incident, |_| ()).await?;
    assert_eq!(record.settlement(), Settlement::Sent, "{record:?}");
    let public: Vec<String> = sqlx::query_scalar(
        r#"SELECT "imageAccessToken" FROM "File" WHERE "isPublic" ORDER BY "imageAccessToken""#,
    )
    .fetch_all(&shop.pool)
    .await?;
    assert_eq!(public, ["included-0123456789ab", "placed-0123456789ab"]);
    Ok(())
}

/// #17117: the feed says of each message whether everyone was sent it, in words of its own, and
/// beside that what went out where.
#[tokio::test]
async fn the_feed_says_what_became_of_each_message() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let incident = shop.incident(json!({})).await?;
    let episode = json!({ "title": "Checkout outage", "currentIncidentStateId": shop.state });
    let episode = shop.row("IncidentEpisode", episode).await?;
    let maintenance = shop.maintenance(json!({})).await?;
    let record = |outcome: Option<Outcome>| {
        let mut page = PageDelivery::to("Shop status", None);
        match outcome {
            Some(outcome) => page.count(Channel::Email, outcome),
            None => page = PageDelivery::passed_over("Shop status", PassedOver::NotificationsOff),
        }
        DeliveryRecord {
            pages: vec![page],
            ..DeliveryRecord::default()
        }
    };
    let (sent, failed, skipped) = (
        record(Some(Outcome::Sent)),
        record(Some(Outcome::Failed)),
        record(None),
    );
    let not_for_the_creation =
        "📧 **No notification sent to subscribers** for the creation of [LINK].";
    let note = [
        "📧 **Notification sent to subscribers** because a public note is added to this [LINK].",
        "📧 **Not every subscriber was sent the notification** that a public note is added to this [LINK].",
        "📧 **No notification sent to subscribers** for the public note on [LINK].",
    ];
    let edited = [
        "📧 **Notification sent to subscribers** because a public note was updated on this [LINK].",
        "📧 **Not every subscriber was sent the notification** that a public note was updated on this [LINK].",
        "📧 **No notification sent to subscribers** for the updated public note on [LINK].",
    ];
    let state = [
        "📧 **Status Page Subscribers have been notified** about the state change of the [LINK] to **On \\*it\\***",
        "📧 **Not every Status Page Subscriber was notified** about the state change of the [LINK] to **On \\*it\\***",
        "📧 **No notification sent to subscribers** for the state change of [LINK] to **On \\*it\\***",
    ];
    for (kind, has_publish_time, said) in [
        (
            Kind::IncidentCreated,
            false,
            [
                "📧 **Subscriber Incident Created Notification Sent for [LINK]**:\nNotification sent to status page subscribers because this incident was created.",
                "📧 **Subscriber Incident Created Notification Failed for some subscribers of [LINK]**:\nNot every status page subscriber was sent the notification that this incident was created. Retry sends it only to the subscribers who were not sent it yet.",
                not_for_the_creation,
            ],
        ),
        (
            Kind::IncidentPostmortemPublished,
            false,
            [
                "📧 **Subscriber Incident Postmortem Notification Sent for [LINK]**:\nNotification sent to status page subscribers because postmortem was published for this incident.",
                "📧 **Not every subscriber was sent the postmortem notification** for [LINK].",
                "📧 **No postmortem notification sent to subscribers** for [LINK].",
            ],
        ),
        (Kind::IncidentNoteCreated, false, note),
        (Kind::IncidentNoteUpdated, false, edited),
        (Kind::IncidentStateChanged, false, state),
        (
            Kind::EpisodeCreated,
            false,
            [
                "📧 **Subscriber Episode Created Notification Sent for [LINK]**:\nNotification sent to status page subscribers because this episode was created.",
                "📧 **Not every subscriber was sent the notification** that [LINK] was created.",
                not_for_the_creation,
            ],
        ),
        (Kind::EpisodeNoteCreated, false, note),
        (Kind::EpisodeNoteUpdated, false, edited),
        (Kind::EpisodeStateChanged, false, state),
        (
            Kind::ScheduledMaintenanceCreated,
            false,
            [
                "📧 **Subscriber Scheduled Maintenance Scheduled Notification Sent for [LINK]**:\nNotification sent to status page subscribers because this scheduled maintenance was created.",
                "📧 **Not every subscriber was sent the notification** that [LINK] was created.",
                not_for_the_creation,
            ],
        ),
        (
            Kind::ScheduledMaintenanceCreated,
            true,
            [
                "📧 **Subscriber Scheduled Maintenance Scheduled Notification Sent for [LINK]**:\nNotification sent to status page subscribers because this scheduled maintenance was published on its status pages.",
                "📧 **Not every subscriber was sent the notification** that [LINK] was published on its status pages.",
                not_for_the_creation,
            ],
        ),
        (Kind::ScheduledMaintenanceNoteCreated, false, note),
        (Kind::ScheduledMaintenanceNoteUpdated, false, edited),
        (Kind::ScheduledMaintenanceStateChanged, false, state),
    ] {
        let (table, place, id) = match kind.subject() {
            Subject::Episode => ("IncidentEpisodeFeed", "incidents/episodes", episode),
            Subject::Maintenance => (
                "ScheduledMaintenanceFeed",
                "scheduled-maintenance-events",
                maintenance,
            ),
            _ => ("IncidentFeed", "incidents", incident),
        };
        let of = |subject: Subject| (kind.subject() == subject).then_some(id);
        let is_note = kind.meta().table.ends_with("PublicNote");
        let payload = EventNotificationPayload {
            project_id: shop.project,
            state_name: Some("On *it*".to_string()),
            is_new_state: kind.is_state_change(),
            note: is_note.then(|| MessageValue::of_markdown("We are *on it*.")),
            has_publish_time,
            incident_id: of(Subject::Incident),
            episode_id: of(Subject::Episode),
            scheduled_maintenance_id: of(Subject::Maintenance),
            ..EventNotificationPayload::default()
        };
        for (record, said, color, counted) in [
            (&sent, said[0], "#3b82f6", "1 email sent."),
            (&failed, said[1], "#ef4444", "nothing sent; 1 email failed."),
            (
                &skipped,
                said[2],
                "#ffbf53",
                "not sent, this status page does not send notifications to its subscribers.",
            ),
        ] {
            write_feed_entry(&shop.deps, kind, &payload, record).await;
            let (entry, more, shown_in) = shop.only_entry(table).await?;
            let link = entry.split_once('[').and_then(|(_, rest)| {
                let (link, _) = rest.split_once(')')?;
                Some(format!("[{link})"))
            });
            let link = link.ok_or(entry.clone())?;
            assert!(link.contains(&format!("/{place}/{id})")), "{link}");
            assert_eq!(entry, said.replace("[LINK]", &link), "{kind:?}");
            assert_eq!(shown_in, color, "{kind:?}");
            let page = format!("**Status pages:**\n\n- **Shop status**: {counted}");
            let is_skipped = color == "#ffbf53";
            let first = match (is_skipped, is_note) {
                (true, _) => "Subscriber notifications were skipped because ",
                (false, true) => "**Public Note:**\n\nWe are *on it*.\n\n",
                (false, false) => &page,
            };
            assert!(more.starts_with(first), "{kind:?}: {more}");
            assert!(more.ends_with(&page), "{kind:?}: {more}");
        }
    }

    // The reminder of a maintenance event.
    let on_no_page = "This scheduled maintenance is on no status page.";
    for (reminded, said, more) in [
        (
            Ok(&sent),
            "🗓️ **Reminder Notification Sent to Subscribers for [LINK]**:\nReminder notification sent to status page subscribers for this maintenance event.",
            "1 email sent.",
        ),
        (
            Ok(&failed),
            "🗓️ **Not every subscriber was sent the reminder** for [LINK].",
            "nothing sent; 1 email failed.",
        ),
        (
            Err(on_no_page),
            "🗓️ **No Reminder Notification Sent to Subscribers for [LINK]**",
            on_no_page,
        ),
    ] {
        write_reminder_entry(&shop.deps, shop.project, maintenance, reminded).await;
        let (entry, information, _) = shop.only_entry("ScheduledMaintenanceFeed").await?;
        let (before, after) = said.split_once("[LINK]").ok_or("no link")?;
        assert!(entry.starts_with(before), "{entry}");
        assert!(entry.ends_with(after), "{entry}");
        assert!(information.ends_with(more), "{information}");
    }
    Ok(())
}

/// #17117: what the job itself writes of a note that went to a webhook and an email address.
#[tokio::test]
async fn the_feed_of_a_note_holds_the_note_and_what_each_page_was_sent() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let incident = shop.incident(json!({})).await?;
    let note = json!({ "incidentId": incident, "note": "We are **on it**.", "isPublished": true });
    let note = merged(note, waiting(Kind::IncidentNoteCreated));
    let note = shop.row("IncidentPublicNote", note).await?;
    let webhooks = shop.told_by(Kind::IncidentNoteCreated).await?;
    assert_eq!(webhooks[0]["data"]["note"], "We are **on it**.");
    assert_eq!(webhooks[0]["data"].get("incidentState"), None);
    let (_, more) = shop.feed("IncidentFeed").await?.remove(0);
    assert_eq!(
        more,
        "**Public Note:**\n\nWe are **on it**.\n\n**Status pages:**\n\n- **Shop status**: 1 \
         email, 1 webhook sent. Subject: \"\\[Update Incident\\] Checkout is down\"."
    );
    let (status, message) = shop.ended(Kind::IncidentNoteCreated, note).await?;
    let all = "Notifications sent successfully to all subscribers. Shop status: 1 email, 1 \
               webhook sent.";
    assert_eq!(
        (status.as_str(), message.as_deref()),
        ("Success", Some(all))
    );
    Ok(())
}

/// #20557: a webhook template is kept and not used, as the Dashboard and the API reference say:
/// a page with one linked sends its webhooks what it sent them before.
#[tokio::test]
async fn a_webhook_template_changes_nothing_that_a_webhook_is_sent() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let kind = Kind::IncidentCreated;
    let incident = shop.incident(waiting(kind)).await?;
    let before = shop.told_by(kind).await?;

    let template = json!({
        "templateName": "Our own payload",
        "eventType": "Subscriber Incident Created",
        "notificationMethod": "Webhook",
        "templateBody": "{\"ours\": \"{{incidentTitle}}\"}",
    });
    let table = "StatusPageSubscriberNotificationTemplate";
    let template = shop.row(table, template).await?;
    let on = json!({
        "statusPageId": shop.page,
        "statusPageSubscriberNotificationTemplateId": template,
    });
    let table = "StatusPageSubscriberNotificationTemplateStatusPage";
    shop.link(table, on).await?;
    let next = shop.incident(waiting(kind)).await?;
    let after = shop.told_by(kind).await?;

    // The same but for the incident it is about.
    let expected = json!(before).to_string();
    let expected = expected.replace(&incident.to_string(), &next.to_string());
    assert_eq!(before.len(), 1);
    assert_eq!(json!(after).to_string(), expected);
    Ok(())
}
