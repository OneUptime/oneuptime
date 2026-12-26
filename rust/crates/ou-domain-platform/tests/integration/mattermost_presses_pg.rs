//! A Mattermost team can be connected to several projects: a button acts in the project of the
//! record it is about, whichever of them was connected last (#16942).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_notifications::workspace_bot_posts::{
    sign_mattermost_action_context, MattermostAction, MattermostSignedActions,
};
use serde_json::json;
use uuid::Uuid;

use crate::common::{router, send_json, TestResult};

const MATTERMOST_TEAM: &str = "team0000000000000000000001";
const CHANNEL: &str = "channel0000000000000000001";
const ADA: &str = "ada00000000000000000000001";
const BOB: &str = "bob00000000000000000000001";

/// A project the Mattermost team is connected to, which people own, each with their account.
fn project_rows(project: Uuid, name: &str, people: &[(Uuid, &str)]) -> String {
    let team = Uuid::new_v4();
    let mut rows = format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, '{name}', '{project}');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'Owners', 'owners-{project}');
           INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, '{project}', '{team}', 'ProjectOwner', false);
           INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "authToken", "workspaceType", "workspaceProjectId", "miscData")
           VALUES (1, '{project}', 'the-token', 'Mattermost', '{MATTERMOST_TEAM}', '{{}}');"#
    );
    for (person, account) in people {
        rows.push_str(&format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{person}', true);
               INSERT INTO "WorkspaceUserAuthToken" ("version", "projectId", "userId", "authToken", "workspaceType", "workspaceUserId", "miscData")
               VALUES (1, '{project}', '{person}', 'the-token', 'Mattermost', '{account}', '{{}}');"#
        ));
    }
    rows
}

#[tokio::test]
async fn a_press_in_mattermost_acts_in_the_project_of_its_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [ada, bob, acme, staging] = [(); 4].map(|()| Uuid::new_v4());
    let [severity, created, acknowledged, incident] = [(); 4].map(|()| Uuid::new_v4());
    let people = format!(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ('{ada}', 1, 'Ada Lovelace', 'ada@example.com', 'ada'),
                  ('{bob}', 1, 'Bob Kahn', 'bob@example.com', 'bob');"#
    );
    let incident_of_acme = format!(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{acme}', 'Critical', 'critical', '#dc2626', 1);
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState")
           VALUES ('{created}', 1, '{acme}', 'Created', 'created', '#dc2626', 1, true, false),
                  ('{acknowledged}', 1, '{acme}', 'Acknowledged', 'acknowledged', '#f59e0b', 2, false, true);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId")
           VALUES ('{incident}', 1, '{acme}', 'Checkout is down', 'checkout-is-down', 7, 'INC-7', '{created}', '{severity}');"#
    );
    // Staging was connected last.
    for rows in [
        people,
        project_rows(acme, "Acme", &[(ada, ADA)]),
        incident_of_acme,
        project_rows(staging, "Staging", &[(ada, ADA), (bob, BOB)]),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
            .execute(&pool)
            .await?;
    }

    let config = PlatformConfig::default();
    let context = sign_mattermost_action_context(
        &config.token_signing_key,
        &MattermostSignedActions {
            team_id: MATTERMOST_TEAM.to_string(),
            channel_id: None,
            actions: vec![MattermostAction {
                action_id: "AcknowledgeIncident".to_string(),
                value: incident.to_string(),
            }],
        },
    )?;
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let app = router(Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )));
    let link = format!("https://oneuptime.com/dashboard/{acme}/incidents/{incident}");
    for (account, answer) in [
        // Bob is in the other project alone.
        (
            BOB,
            "Please connect your Mattermost account in OneUptime before performing actions."
                .to_string(),
        ),
        (
            ADA,
            format!("✅ You acknowledged **[Incident INC-7]({link})**."),
        ),
    ] {
        let press = json!({
            "user_id": account, "team_id": MATTERMOST_TEAM, "channel_id": CHANNEL,
            "context": context,
        });
        let uri = "/api/mattermost/interactive";
        let answered = send_json(&app, Method::POST, uri, &[], &press).await?;
        assert_eq!(answered.status, StatusCode::OK);
        assert_eq!(answered.json()?["ephemeral_text"], answer);
    }
    let moved: Vec<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "projectId", "incidentStateId", "createdByUserId" FROM "IncidentStateTimeline""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(moved, [(acme, acknowledged, Some(ada))]);
    Ok(())
}
