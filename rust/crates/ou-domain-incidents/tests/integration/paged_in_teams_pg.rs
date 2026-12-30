//! Pages that reach people in Microsoft Teams when the server's app is registered in one
//! organization and the project is connected to another (#20817): the bot signs in where its app
//! is, and writes to the person in theirs. When it is not signed in, nobody waits for them.

use crate::blocked_project_pages_pg::written;
use crate::failed_starts_pg::{open, run_sql};
use crate::on_call_world::{
    without_links, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT,
};
use crate::teams_government_pages_pg::{reached_in_teams, ACCOUNT};
use crate::teams_world::said;
use crate::two_at_once_pg::{on_level, stands};
use axum::http::{Method, StatusCode};
use ou_config::EnvSource;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_notifications::teams::fake_microsoft::{FakeMicrosoft, BOT_SIGN_IN};
use serde_json::json;
use std::sync::Arc;

/// The organization the project is connected to.
const ORGANIZATION: &str = "tenant-of-the-project";

/// Connects the project to `microsoft`, on a server with these `settings`.
async fn connect(
    world: &mut OnCallWorld,
    microsoft: &FakeMicrosoft,
    settings: EnvSource,
) -> TestResult {
    let connection = json!({
        "projectId": PROJECT, "workspaceType": "MicrosoftTeams", "authToken": "graph-token",
        "workspaceProjectId": ORGANIZATION,
        "miscData": { "tenantId": ORGANIZATION, "serviceUrl": microsoft.address() },
    });
    written(&world.pool, "WorkspaceProjectAuthToken", connection).await?;
    let live = LiveNotificationDispatcher::clone(&world.live)
        .with_teams_client(microsoft.client())
        .with_env(settings);
    world.live = Arc::new(live);
    Ok(())
}

#[tokio::test]
async fn a_page_and_a_test_page_reach_people_of_another_organization() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let microsoft = FakeMicrosoft::start().await?;
    let settings = EnvSource::from_pairs(FakeMicrosoft::settings());
    connect(&mut world, &microsoft, settings).await?;
    reached_in_teams(&world, ADA, 5).await?;

    let policy = world.policy("Payments", &[(&[ADA], 30)]).await?;
    open(&world, Kind::Incident, policy).await?;
    world.person_page_job(5).await?;
    let asks = json!({
        "userId": ADA, "recordKind": "Incident",
        "severityId": Kind::Incident.severity(Severity::Critical),
    });
    let path = "/on-call-test-page/page-person";
    let (status, answer) = world.send(ADA, Method::POST, path, Some(&asks)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    on_their_way::finish().await;

    let posted = microsoft.posted_in(&format!("a:chat-with-{ACCOUNT}"));
    let cards = posted.iter().map(|sent| &sent["attachments"][0]["content"]);
    let said: Vec<String> = cards.map(said).collect();
    let [page, test_page] = &said[..] else {
        return Err(format!("{said:?}").into());
    };
    assert!(page.contains("Checkout down"), "{page}");
    assert!(test_page.contains("TEST page"), "{test_page}");
    for opened in microsoft.chats_opened() {
        assert_eq!(opened["channelData"]["tenant"]["id"], json!(ORGANIZATION));
    }
    assert_eq!(microsoft.sign_ins(), [BOT_SIGN_IN]);
    Ok(())
}

/// Ada is told in Microsoft Teams alone, and Microsoft does not sign the bot in. Her on-call log
/// says why, the incident's feed that she could not be paged, and the next level is paged.
#[tokio::test]
async fn nobody_waits_for_somebody_whose_message_in_teams_did_not_go_out() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let microsoft = FakeMicrosoft::start().await?;
    let mut settings = EnvSource::from_pairs(FakeMicrosoft::settings());
    settings.set("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "secret-of-last-year");
    connect(&mut world, &microsoft, settings).await?;
    let without_email = format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{ADA}'"#);
    run_sql(&world, &without_email).await?;
    reached_in_teams(&world, ADA, 5).await?;

    let kind = Kind::Incident;
    let policy = world
        .policy("Payments", &[(&[ADA], 30), (&[BOB], 30), (&[CAT], 30)])
        .await?;
    let incident = open(&world, kind, policy).await?;
    world.person_page_job(5).await?;
    world.run_job(5).await?;

    let line: (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "userId" = $1"#,
    )
    .bind(ADA)
    .fetch_one(&world.pool)
    .await?;
    let why = "Microsoft Teams refused the request. If it keeps happening, report it to support with Microsoft Teams' answer. Microsoft Teams said: AADSTS7000215.";
    assert_eq!(line, ("Error".to_string(), why.to_string()));
    let feed = world.feed(kind, incident).await?;
    let could_not = "On-call policy **Payments** could not page **Ada Lovelace** via Microsoft Teams at **Level 1 of 3**.";
    let is_told = feed.iter().any(|entry| without_links(entry) == could_not);
    assert!(is_told, "{feed:?}");
    assert_eq!(world.people_notified(kind, incident).await?, ["Bob"]);
    assert_eq!(stands(&world, kind, incident).await?, on_level(2));
    Ok(())
}
