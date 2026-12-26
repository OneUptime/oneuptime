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
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::user_on_call_pending::USER_ON_CALL_EXECUTE_PENDING;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy_set_as, THE_PROXY};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::json;
use uuid::Uuid;

const TEST: &str =
    "teams_government_pages_pg::pages_in_teams_go_to_the_cloud_that_the_setting_names";

/// Has `person` told in Microsoft Teams `minutes` after they are paged about a critical incident.
async fn reached_in_teams(world: &OnCallWorld, person: Uuid, minutes: i32) -> TestResult {
    let account = json!({
        "projectId": PROJECT, "userId": person, "isVerified": true, "microsoftTeamsUserId": "29:1",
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

/// Runs the job that sends what is due of people's later rules, as the worker has it.
async fn worker_sends_what_is_due(world: &OnCallWorld) -> TestResult {
    let deps = world.workers().with_env(EnvSource::from_process_env()?);
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(&mut registry, &deps);
    let job = USER_ON_CALL_EXECUTE_PENDING;
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    let context = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    registry.resolve(spec).execute(spec, &context).await?;
    Ok(())
}

/// Has three messages sent in Microsoft Teams: `later`'s five minutes into a page, which the
/// worker sends, `now`'s as a page starts, and a test page to `now`. What the log says of each.
async fn paged(world: &OnCallWorld, (now, later): (Uuid, Uuid)) -> TestResult<Vec<String>> {
    let policy = world
        .policy(&format!("Later {later}"), &[(&[later], 30)])
        .await?;
    let incident = open(world, Kind::Incident, policy).await?;
    let five_minutes_on = format!(
        r#"UPDATE "UserOnCallLog" SET "createdAt" = now() - interval '5 minutes'
           WHERE "triggeredByIncidentId" = '{incident}'"#
    );
    run_sql(&world.pool, five_minutes_on).await?;
    worker_sends_what_is_due(world).await?;

    let policy = world.policy(&format!("Now {now}"), &[(&[now], 30)]).await?;
    let critical = Severity::Critical;
    world.open(Kind::Incident, critical, &[policy]).await?;
    let asks = json!({
        "userId": now, "recordKind": "Incident", "severityId": Kind::Incident.severity(critical),
    });
    let path = "/on-call-test-page/page-person";
    let (status, answer) = world.send(ADA, Method::POST, path, Some(&asks)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    on_their_way::finish().await;
    Ok(sqlx::query_scalar(
        r#"SELECT COALESCE("statusMessage", '') FROM "UserOnCallLogTimeline"
           WHERE "userId" IN ($1, $2) AND "userMicrosoftTeamsId" IS NOT NULL"#,
    )
    .bind(now)
    .bind(later)
    .fetch_all(&world.pool)
    .await?)
}

/// A cloud that is not one, and what a page says of it.
const NO_CLOUD: &str = "gcc-hihg";
const NO_CLOUD_SENTENCE: &str = "MICROSOFT_TEAMS_CLOUD is \"gcc-hihg\", which names no Microsoft \
    cloud. Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";

/// Pages people in Microsoft Teams behind an outbound proxy that lets nothing through: with the
/// app's secret, for which Microsoft Entra ID gives a token first, and with the token that the
/// project's connection has, which goes to Microsoft Teams at once.
async fn everybody_is_paged() -> TestResult {
    let is_no_cloud = std::env::var("MICROSOFT_TEAMS_CLOUD").as_deref() == Ok(NO_CLOUD);
    let says = |words: &'static str| {
        if is_no_cloud {
            NO_CLOUD_SENTENCE
        } else {
            words
        }
    };
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (person, minutes) in [(ADA, 0), (BOB, 0), (CAT, 5), (DAN, 5)] {
        reached_in_teams(&world, person, minutes).await?;
    }
    let connection = json!({
        "projectId": PROJECT, "workspaceType": "MicrosoftTeams", "authToken": "made-up-bot-token",
        "workspaceProjectId": "T1", "miscData": { "tenantId": "tenant-1" },
    });
    written(&world.pool, "WorkspaceProjectAuthToken", connection).await?;

    let said = paged(&world, (ADA, CAT)).await?;
    let not_signed_in = says("Microsoft Entra ID could not be reached: the outbound proxy");
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said.iter().all(|line| line.contains(not_signed_in)),
        "{said:?}"
    );

    let without_a_tenant = r#"UPDATE "WorkspaceProjectAuthToken" SET "miscData" = '{}'"#;
    run_sql(&world.pool, without_a_tenant.to_string()).await?;
    let said = paged(&world, (BOB, DAN)).await?;
    let not_delivered = says("Microsoft Teams could not be reached: the outbound proxy");
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said.iter().all(|line| line.contains(not_delivered)),
        "{said:?}"
    );
    Ok(())
}

/// Whom a server whose `MICROSOFT_TEAMS_CLOUD` is `cloud` asks while it pages everybody.
async fn asked_in(cloud: &str) -> TestResult<Vec<String>> {
    let settings = [
        ("HTTPS_PROXY", THE_PROXY),
        ("HTTP_PROXY", THE_PROXY),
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
