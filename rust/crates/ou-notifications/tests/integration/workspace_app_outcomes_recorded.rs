//! How the server's own Slack and Microsoft Teams apps fare, written down as
//! the code that uses them tells it (#14707, Node's
//! `WorkspaceAppHealthStatus.recordOutcome`), on a real PostgreSQL: Slack's
//! requests - a refused one only from a Slack workspace a project here is
//! connected to (#13058) - and token exchanges, and the Teams bot's token
//! requests, posts (#13054) and the tokens Teams sends it, from a connected
//! tenant only (#13057). Each entry is written in Node's shape, only when
//! what was learned is news, and leaves `updatedAt` alone.

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_notifications::workspace_app_health::{
    read_entra_token_answer, read_workspace_app_health, MicrosoftTeamsAppSettings,
    MicrosoftTeamsIncomingOutcome, MicrosoftTeamsPostOutcome, MicrosoftTeamsSignInOutcome,
    SlackAppSettings, SlackExchangeOutcome, WorkspaceAppProblem, WorkspaceAppState,
};
use ou_notifications::workspace_app_outcomes::WorkspaceAppOutcome;
use ou_notifications::workspace_app_recorder::WorkspaceAppHealthRecorder;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TENANT: &str = "AAAAAAAA-2222-3333-4444-555555555555";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn slack_settings() -> SlackAppSettings {
    SlackAppSettings::from_lookup(|name| {
        match name {
            "SLACK_APP_CLIENT_ID" => Some("1234.5678"),
            "SLACK_APP_CLIENT_SECRET" => Some("slack-client-secret"),
            "SLACK_APP_SIGNING_SECRET" => Some("slack-signing-secret"),
            "ENCRYPTION_SECRET" => Some("workspace-apps-test-key"),
            _ => None,
        }
        .map(str::to_string)
    })
}

fn teams_settings() -> MicrosoftTeamsAppSettings {
    MicrosoftTeamsAppSettings::from_lookup(|name| {
        match name {
            "MICROSOFT_TEAMS_APP_CLIENT_ID" => Some("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf"),
            "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => Some("teams-client-secret"),
            "MICROSOFT_TEAMS_APP_TENANT_ID" => Some(TENANT),
            "ENCRYPTION_SECRET" => Some("workspace-apps-test-key"),
            _ => None,
        }
        .map(str::to_string)
    })
}

/// The settings row, last updated long ago.
async fn global_config(pool: &PgPool, updated_at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $2, 1)
           ON CONFLICT ("_id") DO UPDATE
           SET "updatedAt" = EXCLUDED."updatedAt", "slackAppHealth" = NULL,
               "microsoftTeamsAppHealth" = NULL"#,
    )
    .bind(Uuid::nil())
    .bind(updated_at)
    .execute(pool)
    .await
    .map(|_| ())
}

/// A project connected to a workspace of `workspace_type` under `id`; a
/// deleted connection when `is_deleted`.
async fn connection(
    pool: &PgPool,
    workspace_type: &str,
    id: &str,
    is_deleted: bool,
) -> Result<(), sqlx::Error> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("Workspace apps {}", project.simple()))
    .bind(format!("p-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "authToken",
              "workspaceType", "workspaceProjectId", "miscData", "deletedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'token', $3, $4, '{}'::jsonb,
                   CASE WHEN $5 THEN NOW() ELSE NULL END)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(workspace_type)
    .bind(id)
    .bind(is_deleted)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn stored(pool: &PgPool) -> Result<(Option<Value>, Option<Value>), sqlx::Error> {
    read_workspace_app_health(pool).await
}

async fn updated_at(pool: &PgPool) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "updatedAt" FROM "GlobalConfig" WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .fetch_one(pool)
        .await
}

fn refused(ids: &[&str]) -> WorkspaceAppOutcome {
    WorkspaceAppOutcome::SlackRequest {
        is_accepted: false,
        workspace_ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

#[tokio::test]
async fn slacks_requests_refused_from_a_connected_workspace_say_the_signing_secret_is_wrong(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let long_ago = Utc::now() - ChronoDuration::days(30);
    global_config(&pool, long_ago).await?;
    connection(&pool, "Slack", "T0CONNECTED", false).await?;
    connection(&pool, "Slack", "T0DELETED", true).await?;
    connection(&pool, "MicrosoftTeams", "T0TEAMS", false).await?;
    let slack = slack_settings();
    let recorder = WorkspaceAppHealthRecorder::new(
        pool.clone(),
        slack.clone(),
        MicrosoftTeamsAppSettings::default(),
    );
    let t0 = Utc::now() - ChronoDuration::hours(2);
    let minutes = |minutes: i64| t0 + ChronoDuration::minutes(minutes);

    // Anyone can send Slack's routes a request that does not match: one that
    // names no workspace here, a deleted connection's, a Teams tenant's, or
    // nothing says nothing.
    for ids in [
        vec!["T0STRANGER"],
        vec!["T0DELETED"],
        vec!["T0TEAMS"],
        vec![],
    ] {
        recorder.record_at(&refused(&ids), t0).await?;
    }
    assert_eq!(stored(&pool).await?.0, None);

    // Refused from a connected workspace, for ten minutes, three times.
    for minute in [0, 5, 10] {
        recorder
            .record_at(&refused(&["E0OTHER", "T0CONNECTED"]), minutes(minute))
            .await?;
    }
    let entry = stored(&pool).await?.0.ok_or("the Slack entry is written")?;
    assert_eq!(
        entry["signingSecretFingerprint"],
        json!(slack.signing_secret_fingerprint())
    );
    assert_eq!(entry["refusedSince"], json!(iso(minutes(0))));
    assert_eq!(entry["lastRefusedAt"], json!(iso(minutes(10))));
    assert_eq!(entry["refusedCount"], json!(3));
    assert_eq!(entry["refusalsOfConnectedWorkspaces"], json!(true));
    assert!(!entry.to_string().contains("slack-signing-secret"));
    let status = slack.status(Some(&entry));
    assert_eq!(status.state, WorkspaceAppState::Failing);
    assert_eq!(
        status.failures[0].problem,
        WorkspaceAppProblem::SigningSecretRefused
    );
    assert_eq!(status.failures[0].since, Some(iso(minutes(0))));

    // Failing: the same news is written again an hour later, not before.
    recorder
        .record_at(&refused(&["T0CONNECTED"]), minutes(20))
        .await?;
    let entry = stored(&pool).await?.0.ok_or("still written")?;
    assert_eq!(entry["refusedCount"], json!(3));
    assert_eq!(entry["lastRefusedAt"], json!(iso(minutes(10))));

    // One accepted clears it.
    let accepted = WorkspaceAppOutcome::SlackRequest {
        is_accepted: true,
        workspace_ids: Vec::new(),
    };
    recorder.record_at(&accepted, minutes(21)).await?;
    let entry = stored(&pool).await?.0.ok_or("still written")?;
    assert_eq!(entry["refusedSince"], Value::Null);
    assert_eq!(entry["refusedCount"], json!(0));
    assert_eq!(entry["lastAcceptedAt"], json!(iso(minutes(21))));
    let status = slack.status(Some(&entry));
    assert_eq!(status.state, WorkspaceAppState::Working);
    assert_eq!(status.last_worked_at, Some(iso(minutes(21))));

    // Written alone: no hooks, updatedAt as it was.
    assert_eq!(updated_at(&pool).await?.timestamp(), long_ago.timestamp());
    Ok(())
}

#[tokio::test]
async fn an_app_learns_nothing_until_every_setting_of_it_is_set() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    global_config(&pool, Utc::now()).await?;
    let half = SlackAppSettings {
        signing_secret: None,
        ..slack_settings()
    };
    let teams_half = MicrosoftTeamsAppSettings {
        tenant_id: None,
        ..teams_settings()
    };
    let recorder = WorkspaceAppHealthRecorder::new(pool.clone(), half, teams_half);
    let now = Utc::now();
    recorder
        .record_at(
            &WorkspaceAppOutcome::SlackExchange(SlackExchangeOutcome::Exchanged),
            now,
        )
        .await?;
    recorder
        .record_at(
            &WorkspaceAppOutcome::MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome::SignedIn),
            now,
        )
        .await?;
    assert_eq!(stored(&pool).await?, (None, None));
    Ok(())
}

#[tokio::test]
async fn slacks_exchanges_and_the_teams_bots_outcomes_are_written_as_node_wrote_them() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let long_ago = Utc::now() - ChronoDuration::days(30);
    global_config(&pool, long_ago).await?;
    // Connected under the tenant's GUID in another case.
    connection(&pool, "MicrosoftTeams", &TENANT.to_lowercase(), false).await?;
    let slack = slack_settings();
    let teams = teams_settings();
    let recorder = WorkspaceAppHealthRecorder::new(pool.clone(), slack.clone(), teams.clone());
    let t0 = Utc::now() - ChronoDuration::hours(3);
    let minutes = |minutes: i64| t0 + ChronoDuration::minutes(minutes);

    // Slack refuses the app's client secret: failing since then, with its error.
    recorder
        .record_at(
            &WorkspaceAppOutcome::SlackExchange(SlackExchangeOutcome::Refused(
                "bad_client_secret".to_string(),
            )),
            minutes(0),
        )
        .await?;
    let slack_entry = stored(&pool).await?.0.ok_or("the Slack entry is written")?;
    assert_eq!(
        slack_entry["clientFingerprint"],
        json!(slack.client_fingerprint())
    );
    assert_eq!(slack_entry["exchangeFailingSince"], json!(iso(minutes(0))));
    assert_eq!(slack_entry["exchangeError"], json!("bad_client_secret"));
    let status = slack.status(Some(&slack_entry));
    assert_eq!(
        status.failures[0].problem,
        WorkspaceAppProblem::ClientCredentialsRefused
    );

    // Entra refuses the Teams app's expired secret, as the bot asked for a token.
    let expired = read_entra_token_answer(
        401,
        Some("Unauthorized"),
        r#"{"error":"invalid_client","error_description":"AADSTS7000222: The provided client secret keys for app '0e5480fd' are expired. Trace ID: 1","error_codes":[7000222]}"#,
    );
    recorder
        .record_at(
            &WorkspaceAppOutcome::MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome::NotSignedIn(
                expired,
            )),
            minutes(1),
        )
        .await?;
    // The Bot Framework refuses the bot itself.
    recorder
        .record_at(
            &WorkspaceAppOutcome::MicrosoftTeamsPost(MicrosoftTeamsPostOutcome::Refused(
                "403 BotNotRegistered".to_string(),
            )),
            minutes(2),
        )
        .await?;
    let teams_entry = stored(&pool).await?.1.ok_or("the Teams entry is written")?;
    assert_eq!(teams_entry["fingerprint"], json!(teams.fingerprint()));
    assert_eq!(teams_entry["failingSince"], json!(iso(minutes(1))));
    assert_eq!(teams_entry["problem"], json!("secret-expired"));
    assert_eq!(teams_entry["errorCode"], json!("AADSTS7000222"));
    assert_eq!(teams_entry["botRefusedSince"], json!(iso(minutes(2))));
    assert_eq!(teams_entry["botRefusal"], json!("403 BotNotRegistered"));
    let status = teams.status(Some(&teams_entry));
    assert_eq!(
        status
            .failures
            .iter()
            .map(|failure| failure.problem)
            .collect::<Vec<_>>(),
        vec![
            WorkspaceAppProblem::SecretExpired,
            WorkspaceAppProblem::BotRefused
        ]
    );

    // Tokens Teams sends for another app ID: counted only from a tenant a
    // project here is connected to.
    let mismatch = MicrosoftTeamsIncomingOutcome::Refused {
        problem: WorkspaceAppProblem::BotAppIdMismatch,
        refusal: "9a9a9a9a-0000-1111-2222-333333333333".to_string(),
    };
    recorder
        .record_at(
            &WorkspaceAppOutcome::MicrosoftTeamsIncoming {
                outcome: mismatch.clone(),
                tenant_id: Some("bbbbbbbb-2222-3333-4444-555555555555".to_string()),
            },
            minutes(3),
        )
        .await?;
    recorder
        .record_at(
            &WorkspaceAppOutcome::MicrosoftTeamsIncoming {
                outcome: mismatch.clone(),
                tenant_id: None,
            },
            minutes(3),
        )
        .await?;
    let teams_entry = stored(&pool).await?.1.ok_or("still written")?;
    assert_eq!(teams_entry["incomingRefusedCount"], json!(0));
    for minute in [4, 5, 6] {
        recorder
            .record_at(
                &WorkspaceAppOutcome::MicrosoftTeamsIncoming {
                    outcome: mismatch.clone(),
                    tenant_id: Some(TENANT.to_string()),
                },
                minutes(minute),
            )
            .await?;
    }
    let teams_entry = stored(&pool).await?.1.ok_or("still written")?;
    assert_eq!(
        teams_entry["incomingFingerprint"],
        json!(teams.incoming_fingerprint())
    );
    assert_eq!(teams_entry["incomingRefusedCount"], json!(3));
    assert_eq!(teams_entry["incomingRefusedSince"], json!(iso(minutes(4))));
    assert_eq!(teams_entry["incomingProblem"], json!("bot-app-id-mismatch"));
    let status = teams.status(Some(&teams_entry));
    assert_eq!(status.failures.len(), 3);
    assert_eq!(
        status.failures[2].app_id.as_deref(),
        Some("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf")
    );

    // Everything works again: a token accepted, a post that went out, a sign-in.
    for (outcome, minute) in [
        (
            WorkspaceAppOutcome::MicrosoftTeamsIncoming {
                outcome: MicrosoftTeamsIncomingOutcome::Accepted,
                tenant_id: None,
            },
            7,
        ),
        (
            WorkspaceAppOutcome::MicrosoftTeamsPost(MicrosoftTeamsPostOutcome::Posted),
            8,
        ),
        (
            WorkspaceAppOutcome::MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome::SignedIn),
            9,
        ),
    ] {
        recorder.record_at(&outcome, minutes(minute)).await?;
    }
    let teams_entry = stored(&pool).await?.1.ok_or("still written")?;
    assert_eq!(teams_entry["incomingRefusedCount"], json!(0));
    assert_eq!(teams_entry["botRefusedSince"], Value::Null);
    assert_eq!(teams_entry["failingSince"], Value::Null);
    assert_eq!(teams_entry["lastSignedInAt"], json!(iso(minutes(9))));
    assert_eq!(
        teams.status(Some(&teams_entry)).state,
        WorkspaceAppState::Working
    );
    assert!(!teams_entry.to_string().contains("teams-client-secret"));
    assert_eq!(updated_at(&pool).await?.timestamp(), long_ago.timestamp());
    Ok(())
}
