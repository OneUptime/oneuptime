//! Pages in Microsoft Teams of a server whose Teams app is in a cloud of the US government
//! (#18620): each asks for the bot's token at that cloud's sign-in and goes to its Bot Framework
//! service, whether the server or its jobs send it, and so does a test page. Nothing asks the
//! commercial cloud. Where the setting names no cloud, nothing is asked at all, and each page says
//! which setting to put right (#18621).

use crate::blocked_project_pages_pg::written;
use crate::failed_starts_pg::open;
use crate::on_call_world::{
    run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_config::EnvSource;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::user_on_call_pending::USER_ON_CALL_EXECUTE_PENDING;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy_set_as, THE_PROXY};
use ou_notifications::teams::fake_microsoft::{FakeMicrosoft, BOT_SIGN_IN};
use ou_notifications::teams::MicrosoftTeamsClient;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const TEST: &str =
    "teams_government_pages_pg::pages_in_teams_go_to_the_cloud_that_the_setting_names";

/// The account in Microsoft Teams that people are told at.
pub(crate) const ACCOUNT: &str = "29:1";

/// Has `person` told in Microsoft Teams `minutes` after they are paged about a critical incident.
pub(crate) async fn reached_in_teams(
    world: &OnCallWorld,
    person: Uuid,
    minutes: i32,
) -> TestResult {
    let account = json!({
        "projectId": PROJECT, "userId": person, "isVerified": true, "microsoftTeamsUserId": ACCOUNT,
    });
    let account = written(&world.pool, "UserMicrosoftTeams", account).await?;
    let rule = json!({
        "projectId": PROJECT, "userId": person, "userMicrosoftTeamsId": account,
        "ruleType": "When incident on-call policy is executed",
        "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
        "notifyAfterMinutes": minutes, "isOptOut": false,
    });
    written(&world.pool, "UserNotificationRule", rule).await?;
    Ok(())
}

/// Runs the job that sends what is due of people's later rules, as the `worker` has it.
pub(crate) async fn worker_sends_what_is_due(worker: &ExecutorDeps) -> TestResult {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(&mut registry, worker);
    let job = USER_ON_CALL_EXECUTE_PENDING;
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    let context = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    registry.resolve(spec).execute(spec, &context).await?;
    Ok(())
}

/// Opens an incident that pages `person`.
async fn page(world: &OnCallWorld, person: Uuid) -> TestResult<Uuid> {
    let policy = format!("Of {person}");
    let policy = world.policy(&policy, &[(&[person], 30)]).await?;
    open(world, Kind::Incident, policy).await
}

/// Ada sends `person` a test page.
async fn test_page(world: &OnCallWorld, person: Uuid) -> TestResult {
    let asks = json!({
        "userId": person, "recordKind": "Incident",
        "severityId": Kind::Incident.severity(Severity::Critical),
    });
    let path = "/on-call-test-page/page-person";
    let (status, answer) = world.send(ADA, Method::POST, path, Some(&asks)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    on_their_way::finish().await;
    Ok(())
}

/// What the log says of each message in Microsoft Teams to `people`.
async fn said_to(world: &OnCallWorld, people: [Uuid; 2]) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT COALESCE("statusMessage", '') FROM "UserOnCallLogTimeline"
           WHERE "userId" = ANY($1) AND "userMicrosoftTeamsId" IS NOT NULL"#,
    )
    .bind(&people[..])
    .fetch_all(&world.pool)
    .await?)
}

/// A cloud that is not one, and what a page says of it.
const NO_CLOUD: &str = "gcc-hihg";
const NO_CLOUD_SENTENCE: &str = "MICROSOFT_TEAMS_CLOUD is \"gcc-hihg\", which names no Microsoft \
    cloud. Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";

/// Pages people in Microsoft Teams behind an outbound proxy that lets nothing through: first with
/// Microsoft's own sign-in, then with one on this machine, which gives the token that goes to
/// Microsoft Teams.
async fn everybody_is_paged() -> TestResult {
    let cloud = std::env::var("MICROSOFT_TEAMS_CLOUD")?;
    let is_no_cloud = cloud == NO_CLOUD;
    let says = |words: &'static str| {
        if is_no_cloud {
            NO_CLOUD_SENTENCE
        } else {
            words
        }
    };
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (person, minutes) in [(ADA, 0), (BOB, 0), (CAT, 5), (DAN, 5)] {
        reached_in_teams(&world, person, minutes).await?;
    }
    let connection = json!({
        "projectId": PROJECT, "workspaceType": "MicrosoftTeams", "authToken": "made-up-bot-token",
        "workspaceProjectId": "T1", "miscData": { "tenantId": "tenant-1" },
    });
    written(&world.pool, "WorkspaceProjectAuthToken", connection).await?;

    // Cat's comes five minutes into her page, from the worker, and Ada's as hers starts.
    let incident = page(&world, CAT).await?;
    let five_minutes_on = format!(
        r#"UPDATE "UserOnCallLog" SET "createdAt" = now() - interval '5 minutes'
           WHERE "triggeredByIncidentId" = '{incident}'"#
    );
    run_sql(&world.pool, five_minutes_on).await?;
    let worker = world.workers().with_env(EnvSource::from_process_env()?);
    worker_sends_what_is_due(&worker).await?;
    page(&world, ADA).await?;
    test_page(&world, ADA).await?;
    let said = said_to(&world, [ADA, CAT]).await?;
    let not_signed_in = says("Microsoft Entra ID could not be reached: the outbound proxy");
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said.iter().all(|line| line.contains(not_signed_in)),
        "{said:?}"
    );

    let microsoft = FakeMicrosoft::start().await?;
    let mut teams = MicrosoftTeamsClient::of_setting(Some(&cloud));
    teams.sign_in_origin_override = Some(microsoft.address().to_string());
    let live = LiveNotificationDispatcher::clone(&world.live)
        .with_teams_client(teams)
        .with_env(EnvSource::from_pairs(FakeMicrosoft::settings()));
    world.live = Arc::new(live);
    page(&world, DAN).await?;
    world.person_page_job(5).await?;
    test_page(&world, BOB).await?;
    let said = said_to(&world, [BOB, DAN]).await?;
    let not_delivered = says("Microsoft Teams could not be reached: the outbound proxy");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said.iter().all(|line| line.contains(not_delivered)),
        "{said:?}"
    );
    // The token it asked for is the one of the government's Bot Framework.
    let of_the_government = BOT_SIGN_IN.replace("botframework.com", "botframework.us");
    let asked = if is_no_cloud {
        vec![]
    } else {
        vec![of_the_government]
    };
    assert_eq!(microsoft.sign_ins(), asked);
    Ok(())
}

/// Whom a server whose `MICROSOFT_TEAMS_CLOUD` is `cloud` asks while it pages everybody.
async fn asked_in(cloud: &str) -> TestResult<Vec<String>> {
    let settings = [
        ("HTTPS_PROXY", THE_PROXY),
        ("HTTP_PROXY", THE_PROXY),
        ("NO_PROXY", "127.0.0.1"),
        ("MICROSOFT_TEAMS_CLOUD", cloud),
        ("MICROSOFT_TEAMS_APP_CLIENT_ID", "app-1"),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "made-up-app-secret"),
    ];
    let (mut asked, _) = run_behind_a_proxy_set_as(TEST, &settings).await?;
    asked.sort_unstable();
    asked.dedup();
    Ok(asked)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_in_teams_go_to_the_cloud_that_the_setting_names() -> TestResult {
    if is_behind_a_proxy() {
        return everybody_is_paged().await;
    }
    let _database = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::PG_URL_VAR)?);
    let (high, dod, none) =
        tokio::try_join!(asked_in("gcc-high"), asked_in("dod"), asked_in(NO_CLOUD))?;
    let sign_in = "CONNECT login.microsoftonline.us:443";
    assert_eq!(
        high,
        [sign_in, "CONNECT smba.infra.gov.teams.microsoft.us:443"]
    );
    assert_eq!(
        dod,
        [sign_in, "CONNECT smba.infra.dod.teams.microsoft.us:443"]
    );
    assert!(none.is_empty(), "{none:?}");
    Ok(())
}
