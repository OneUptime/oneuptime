//! A person's webhook that is away is asked again a second and two seconds later, as Node asks
//! it, and a service that does not answer holds up no other notice (#17524).

use super::{local_ssrf_policy, seed_timeline, AllEnterpriseFeatures};
use crate::execution::JobDeadline;
use crate::executors::owner_events;
use crate::notices_on_their_way;
use crate::test_helpers::{capture_mail_service, seed_row, test_deps, Endpoint};
use crate::user_notifications::{
    ChannelDispatcher, NotificationAbout, EVENT_INCIDENT_CREATED_OWNER,
};
use axum::Router;
use chrono::Utc;
use ou_config::EnvSource;
use serde_json::json;
use sqlx::PgPool;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpSocket};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The address of an endpoint that is being started: it refuses every connection for `away`.
async fn starting_for(away: Duration) -> std::io::Result<String> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let url = format!("http://{}", socket.local_addr()?);
    tokio::spawn(async move {
        sleep(away).await;
        if let Ok(listener) = socket.listen(16) {
            let _ = axum::serve(listener, Router::new().fallback(|| async {})).await;
        }
    });
    Ok(url)
}

/// The address of a service that takes requests and answers none.
async fn silent() -> std::io::Result<String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let mut taken = Vec::new();
        while let Ok((connection, _)) = listener.accept().await {
            taken.push(connection);
        }
    });
    Ok(url)
}

#[tokio::test]
async fn a_page_reaches_a_webhook_that_is_away_for_two_seconds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_row(&pool, "", "Project", json!({ "name": "Example" })).await?;
    let person = json!({ "email": "oncall@example.com", "name": "Olive" });
    let person = seed_row(&pool, "", "User", person).await?;
    let (project_id, user_id) = (Uuid::parse_str(&project)?, Uuid::parse_str(&person)?);
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_ssrf_policy(local_ssrf_policy());

    let away = Duration::from_secs(2);
    for refuses_connections in [false, true] {
        let url = if refuses_connections {
            starting_for(away).await?
        } else {
            Endpoint::away_for(away).await?.url
        };
        let line = seed_timeline(&pool, project_id, user_id, "Sending", "Sending.").await?;
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            user_on_call_log_timeline_id: Some(line),
            ..NotificationAbout::default()
        };
        let page = json!({ "title": "Checkout is down" });
        let sent = dispatcher
            .send_webhook(&url, None, Some("on-call.page"), &page, &about)
            .await;
        assert!(sent.sent, "{}", sent.status_message);
        let status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
                .bind(line)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "Sent");
    }
    let logged: Vec<(String, bool)> =
        sqlx::query_as(r#"SELECT "status", "attempts" > 1 FROM "WebhookLog""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(logged, vec![("Success".to_string(), true); 2]);
    Ok(())
}

/// Somebody who is told of an incident they own by email, by their webhook and by the custom
/// channels.
async fn owner(
    pool: &PgPool,
    project: &str,
    incident: &str,
    webhook: &str,
    name: &str,
) -> TestResult {
    let email = format!("{name}@example.com");
    let person = seed_row(pool, "", "User", json!({ "email": email, "name": name })).await?;
    let team = seed_row(pool, project, "Team", json!({ "name": name })).await?;
    for (table, row) in [
        (
            "TeamMember",
            json!({ "teamId": team, "userId": person, "hasAcceptedInvitation": true }),
        ),
        (
            "UserEmail",
            json!({
                "userId": person, "email": email, "isVerified": true, "verificationCode": "1",
            }),
        ),
        (
            "UserWebhook",
            json!({ "userId": person, "name": "Own", "webhookUrl": webhook }),
        ),
        (
            "UserNotificationSetting",
            json!({
                "userId": person, "eventType": EVENT_INCIDENT_CREATED_OWNER,
                "alertByEmail": true, "alertByWebhook": true, "alertByCustomChannel": true,
            }),
        ),
        (
            "IncidentOwnerUser",
            json!({ "incidentId": incident, "userId": person }),
        ),
    ] {
        seed_row(pool, project, table, row).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_service_that_does_not_answer_holds_up_no_other_notice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_row(&pool, "", "Project", json!({ "name": "Example" })).await?;
    let state = json!({ "name": "Open", "color": "#ff0000", "order": 1, "isCreatedState": true });
    let state = seed_row(&pool, &project, "IncidentState", state).await?;
    let severity = json!({ "name": "Critical", "color": "#ff0000", "order": 1 });
    let severity = seed_row(&pool, &project, "IncidentSeverity", severity).await?;
    let incident = json!({
        "title": "Checkout is down", "incidentNumber": 1, "createdAt": "2026-01-01T00:00:00Z",
        "incidentSeverityId": severity, "currentIncidentStateId": state,
    });
    let incident = seed_row(&pool, &project, "Incident", incident).await?;

    // In the order they are read in, the one that does not answer comes first.
    let (nobody, pager) = (silent().await?, Endpoint::away_for(Duration::ZERO).await?);
    for (name, url) in [("A pager", nobody.clone()), ("B pager", pager.url.clone())] {
        let channel = json!({
            "name": name, "transport": "http", "secret": "made-up", "webhookUrl": url,
            "isEnabled": true, "mqttRetain": false,
        });
        seed_row(&pool, "", "CustomNotificationChannel", channel).await?;
    }
    for name in ["ann", "ben", "cat"] {
        owner(&pool, &project, &incident, &nobody, name).await?;
    }

    let (mail, emails) = capture_mail_service(&pool, false);
    let deps = test_deps(pool)
        .with_mail_service(mail)
        .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
        .with_env(EnvSource::from_pairs([(
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "127.0.0.1",
        )]));
    let begun = Instant::now();
    let name = "IncidentOwner:SendCreatedResourceEmail";
    owner_events::run(&deps, name, &JobDeadline::none(), Utc::now()).await?;
    // One that does not answer is asked three times, and waited for ten seconds each time.
    let all_told = timeout(Duration::from_secs(25), async {
        while pager.asked().len() < 3 || emails.lock().await.len() < 3 {
            sleep(Duration::from_millis(20)).await;
        }
    });
    if all_told.await.is_err() {
        let (paged, emailed) = (pager.asked().len(), emails.lock().await.len());
        return Err(format!("told by the other channel: {paged}, by email: {emailed}").into());
    }
    assert!(begun.elapsed() < Duration::from_secs(25));
    assert!(notices_on_their_way::left() > 0, "it does not answer");
    Ok(())
}
