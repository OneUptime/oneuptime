//! What a project's organization in Microsoft Teams is read with, through Microsoft Graph: the
//! token that the project's connection keeps, which is the one an admin's consent renewed, else a
//! new one, kept there for every server. When Microsoft does not sign the server's app in, whoever
//! waits is told that, and not that the project is not connected.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps};
use ou_notifications::teams::fake_microsoft::{FakeMicrosoft, GRAPH_TOKEN};
use ou_notifications::teams::MicrosoftTeamsCloud;
use ou_notifications::workspace_connection::{read_project_auth, ProjectAuth};
use ou_notifications::workspace_user_groups::teams::TeamsConnection;
use ou_notifications::workspace_user_groups::{
    iso_time, GroupWorkspace, ManagerError, WorkspaceUserGroupManager, WorkspaceUserGroupSync,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::workspace_broken_posts_pg::{
    refuse, stop_refusing, TestResult, World, NEW_GRAPH_TOKEN as NEW, TEAM, TENANT,
};

const KEPT: &str = "kept.graph.token";

/// What Entra ID says once the secret of the server's app ran out.
const SECRET_RAN_OUT: &str = "AADSTS7000222: The provided client secret keys for app 'app-id' are \
                              expired. Trace ID: made-up-trace";

struct Acme {
    world: World,
    project: Uuid,
}

impl Acme {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let project = world.project("Acme").await?;
        world.connect(project, "MicrosoftTeams", "graph").await?;
        Ok(Some(Self { world, project }))
    }

    async fn connection(&self) -> TestResult<ProjectAuth> {
        let project = self.project.to_string();
        let auth = read_project_auth(&self.world.service, &project, "MicrosoftTeams").await?;
        auth.ok_or_else(|| "the project is connected".into())
    }

    /// The project's connection keeps `token` from now on, which is good for `minutes`: for how
    /// long is not always known.
    async fn keeps(&self, token: &str, minutes: Option<i64>) -> TestResult {
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        let runs_out = minutes.map(|minutes| Utc::now() + Duration::minutes(minutes));
        let token = json!({
            "authToken": token,
            "authTokenExpiresAt": runs_out.map(iso_time),
        });
        let connected = json!({ "projectId": self.project.to_string() });
        let table = find_table("WorkspaceProjectAuthToken").ok_or("the connections")?;
        let server = InteractionProps::root();
        let service = &self.world.service;
        let kept = service.update_one_by(table, object(connected), object(token), &server);
        assert_eq!(kept.await?, 1);
        Ok(())
    }

    /// Reads what was said in a channel, for Generate with AI: how often the app signed in for
    /// it, and the token it was read with, if it was.
    async fn reads_a_channel(&self) -> (usize, Option<String>) {
        let ops = json!([{
            "id": "19:ops@thread.tacv2", "name": "Ops", "workspaceType": "MicrosoftTeams",
            "teamId": TEAM,
        }]);
        self.world.workspaces.lock().asked.clear();
        let engine = self.world.engine();
        let project = self.project.to_string();
        engine.channel_messages(&project, &ops, 10, None).await;
        let asked = self.world.workspaces.lock().asked.clone();
        let sign_in = format!("POST /{TENANT}/oauth2/v2.0/token ");
        let read = format!("GET /v1.0/teams/{TEAM}/channels/19:ops@thread.tacv2/messages Bearer ");
        let token = asked.iter().find_map(|asked| asked.strip_prefix(&read));
        let token = token.and_then(|rest| rest.split(' ').next());
        let sign_ins = asked.iter().filter(|asked| asked.starts_with(&sign_in));
        (sign_ins.count(), token.map(str::to_owned))
    }
}

#[tokio::test]
async fn a_projects_organization_is_read_with_the_token_its_connection_keeps() -> TestResult {
    let acme = ou_testkit::or_skip!(Acme::new().await?);
    let sign_in = ["/oauth2/v2.0/token", "graph.microsoft.com"];
    for (kept, minutes, is_signed_in, sign_ins, read_with) in [
        (KEPT, Some(60), true, 0, Some(KEPT)),
        // Five minutes before it runs out a new one is asked for. The old one does until then.
        (KEPT, Some(4), true, 1, Some(NEW)),
        (KEPT, Some(4), false, 1, Some(KEPT)),
        (KEPT, None, true, 1, Some(NEW)),
        (KEPT, None, false, 1, Some(KEPT)),
        (KEPT, Some(-1), true, 1, Some(NEW)),
        (KEPT, Some(-1), false, 1, None),
        // What a connection keeps before its first token is none.
        ("graph", Some(60), true, 1, Some(NEW)),
        ("graph", Some(60), false, 1, None),
    ] {
        let case = format!("{kept} for {minutes:?} minutes, signed in: {is_signed_in}");
        let workspaces = &acme.world.workspaces;
        stop_refusing(workspaces);
        if !is_signed_in {
            let refused = json!({ "error_description": SECRET_RAN_OUT });
            refuse(workspaces, &sign_in, 401, refused);
        }
        acme.keeps(kept, minutes).await?;
        let read = acme.reads_a_channel().await;
        assert_eq!(read, (sign_ins, read_with.map(str::to_owned)), "{case}");

        let connection = acme.connection().await?;
        assert_eq!(connection.auth_token, read_with.unwrap_or(kept), "{case}");
        if read_with == Some(NEW) {
            let left = connection.auth_token_expires_at.map(|at| at - Utc::now());
            let left = left.ok_or("when the new token runs out")?.num_minutes();
            assert!((55..=60).contains(&left), "{case}: {left}");
            // Every member may read this part of the connection.
            assert!(!connection.misc_data.to_string().contains(NEW), "{case}");
            // The next read, on whichever server, asks for no other one.
            let read = acme.reads_a_channel().await;
            assert_eq!(read, (0, Some(NEW.to_owned())), "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn each_microsoft_cloud_has_a_graph_of_its_own_to_sign_in_to() -> TestResult {
    let acme = ou_testkit::or_skip!(Acme::new().await?);
    let microsoft = FakeMicrosoft::start().await?;
    let app = FakeMicrosoft::app();
    let service = &acme.world.service;
    let connected_to = |tenant: &str| TeamsConnection {
        project_id: Uuid::new_v4().to_string(),
        tenant_id: tenant.to_owned(),
        auth_token: "graph".to_owned(),
        auth_token_expires_at: None,
        misc_data: json!({}),
    };
    for (cloud, graph) in [
        (MicrosoftTeamsCloud::Commercial, "graph.microsoft.com"),
        (MicrosoftTeamsCloud::Gcc, "graph.microsoft.com"),
        (MicrosoftTeamsCloud::GccHigh, "graph.microsoft.us"),
        (MicrosoftTeamsCloud::DoD, "dod-graph.microsoft.us"),
    ] {
        let mut client = microsoft.client();
        client.cloud = cloud;
        let connection = connected_to(" the-projects ");
        let token = client.graph_token(&app, service, &connection).await?;
        assert_eq!(token, format!("{GRAPH_TOKEN}the-projects"));
        let asked = format!("/the-projects/oauth2/v2.0/token for https://{graph}/.default");
        assert_eq!(microsoft.sign_ins().pop(), Some(asked));

        // A connection that names no organization is none.
        let none = client.graph_token(&app, service, &connected_to(" ")).await;
        assert_eq!(
            none.err().map(|none| none.to_string()).as_deref(),
            Some("This project is not connected to Microsoft Teams. Please go to Project Settings and connect the account.")
        );
    }
    assert_eq!(microsoft.sign_ins().len(), 4);
    Ok(())
}

#[tokio::test]
async fn who_waits_is_told_why_microsoft_did_not_sign_the_app_in() -> TestResult {
    let acme = ou_testkit::or_skip!(Acme::new().await?);
    let (world, project) = (&acme.world, acme.project);
    let auth = acme.connection().await?;
    let mut client = world.posts().teams_client().clone();
    client.retry_max_attempts = 0;
    let posts = world.posts().with_teams_client(client.clone());
    let tags = WorkspaceUserGroupSync::new(world.pool.clone(), Arc::clone(&world.service))
        .with_teams(client, World::teams_app());
    let settings = WorkspaceUserGroupManager::new(&tags);

    for (status, answer, of_a_channel, of_tags) in [
        (
            401,
            json!({ "error": "invalid_client", "error_description": SECRET_RAN_OUT }),
            "Microsoft Teams refused the request. If it keeps happening, report it to support with Microsoft Teams' answer. Microsoft Teams said: AADSTS7000222.",
            "Microsoft Teams refused: AADSTS7000222.",
        ),
        (
            503,
            json!({}),
            "Microsoft Teams could not answer just now. Try again in a few minutes. Microsoft Teams said: REQUEST_SEND_ERROR.",
            "Microsoft Teams didn't answer. Try again in a minute.",
        ),
    ] {
        stop_refusing(&world.workspaces);
        refuse(&world.workspaces, &["/oauth2/v2.0/token"], status, answer);

        // A channel for a record, and the teams a rule's channel can be in.
        let teams = WorkspaceType::MicrosoftTeams;
        let opened = posts.create_channel(project, teams, &auth, "Checkout", false, Some(TEAM));
        let refused = opened.await.err().map(|refused| refused.reason);
        assert_eq!(refused.as_deref(), Some(of_a_channel));
        let listed = posts.refresh_teams(project, &auth).await;
        assert_eq!(listed, Err(of_a_channel.to_owned()));

        // The tags of a team that can follow who is on call.
        let teams = GroupWorkspace::MicrosoftTeams;
        let props = InteractionProps::root();
        let offered = settings.available(teams, Some(TEAM), project, &props).await;
        assert_eq!(offered, Err(ManagerError::BadData(of_tags.to_owned())));
    }
    Ok(())
}
