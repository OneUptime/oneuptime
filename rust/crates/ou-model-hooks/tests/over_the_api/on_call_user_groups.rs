//! A user group in Slack, or a tag in Microsoft Teams, belongs to the on-call schedules it
//! follows, as an announcement to its status pages: somebody whose on-call role is limited to
//! labels, or to what they own, makes, changes and deletes the groups of the schedules the role
//! reaches, and not another team's. Whoever follows a group pages who is in it, so a group that
//! another team takes over pages the wrong people.

use crate::server::{allow, Caller, Grant, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const PATH: &str = "/workspace-user-group";

/// A project where the web team and the security team each have on-call schedules with a label.
struct Scene {
    server: Server,
    web_label: String,
    /// The web team's two schedules, and the security team's one.
    web: String,
    web_too: String,
    security: String,
}

impl Scene {
    async fn new() -> TestResult<Option<Self>> {
        let Some(server) = Server::start().await? else {
            return Ok(None);
        };
        let mut labels = Vec::new();
        for _ in 0..2 {
            let name = Uuid::new_v4().to_string();
            let label =
                json!({ "name": name, "slug": name, "color": "#000000", "isArchived": false });
            labels.push(server.row("Label", label).await?);
        }
        let mut schedules = Vec::new();
        for label in [&labels[0], &labels[0], &labels[1]] {
            let schedule = server.named("OnCallDutyPolicySchedule").await?;
            server
                .run(
                    r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
                    &[&schedule, label],
                )
                .await?;
            schedules.push(schedule);
        }
        let [web, web_too, security] = <[String; 3]>::try_from(schedules).map_err(|_| "three")?;
        Ok(Some(Self {
            server,
            web_label: labels.swap_remove(0),
            web,
            web_too,
            security,
        }))
    }

    /// Somebody in one team, which has `grants` and owns the web team's schedules.
    async fn member(&self, grants: &[Grant<'_>]) -> TestResult<Caller> {
        let team = self.server.team(grants).await?;
        for schedule in [&self.web, &self.web_too] {
            let owner = json!({ "onCallDutyPolicyScheduleId": schedule, "teamId": team });
            self.server
                .row("OnCallDutyPolicyScheduleOwnerTeam", owner)
                .await?;
        }
        self.server.member_of(&team).await
    }

    /// A user group that follows `schedules`.
    async fn group(&self, schedules: &[&str]) -> TestResult<String> {
        let id = Uuid::new_v4().to_string();
        let group = json!({ "workspaceType": "Slack", "workspaceGroupId": id, "name": "On call" });
        let group = self.server.row("WorkspaceUserGroup", group).await?;
        for schedule in schedules {
            self.server
                .run(
                    r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId") VALUES ($1::uuid, $2::uuid)"#,
                    &[&group, schedule],
                )
                .await?;
        }
        Ok(group)
    }

    /// The schedules `group` follows; none once it is deleted.
    async fn follows(&self, group: &str) -> TestResult<BTreeSet<String>> {
        let schedules: Vec<String> = sqlx::query_scalar(
            r#"SELECT f."onCallDutyPolicyScheduleId"::text
               FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" f
               JOIN "WorkspaceUserGroup" g ON g."_id" = f."workspaceUserGroupId"
               WHERE g."_id" = $1::uuid AND g."deletedAt" IS NULL"#,
        )
        .bind(group)
        .fetch_all(&self.server.pool)
        .await?;
        Ok(schedules.into_iter().collect())
    }

    /// The groups `caller` is answered when they list them.
    async fn listed(&self, caller: &Caller) -> TestResult<BTreeSet<String>> {
        let asked = json!({ "query": {}, "select": { "_id": true }, "sort": {} });
        let path = format!("{PATH}/get-list");
        let (status, answer) = self.server.ask(caller, Method::POST, &path, asked).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let rows = answer["data"].as_array().ok_or("no list")?;
        let ids = rows.iter().filter_map(|row| row["_id"].as_str());
        Ok(ids.map(str::to_string).collect())
    }

    /// `caller` lets `group` follow `schedules` alone.
    async fn change(
        &self,
        caller: &Caller,
        group: &str,
        schedules: &[&str],
    ) -> TestResult<(StatusCode, Value)> {
        let body = json!({ "data": { "onCallDutyPolicySchedules": schedules } });
        let path = format!("{PATH}/{group}");
        self.server.ask(caller, Method::PUT, &path, body).await
    }

    async fn delete(&self, caller: &Caller, group: &str) -> TestResult<(StatusCode, Value)> {
        let path = format!("{PATH}/{group}");
        self.server
            .ask(caller, Method::DELETE, &path, json!({}))
            .await
    }

    /// What a request says to add a group that follows `schedule`.
    fn new_group(schedule: &str) -> Value {
        let id = Uuid::new_v4().to_string();
        json!({
            "workspaceType": "Slack",
            "workspaceGroupId": id,
            "name": "On call",
            "onCallDutyPolicySchedules": [schedule],
        })
    }
}

fn these(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

#[tokio::test]
async fn a_user_group_is_changed_by_whoever_reaches_a_schedule_it_follows() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let server = &scene.server;
    let labels = [scene.web_label.as_str()];
    let with_a_label = [allow("OnCallMember", &labels)];
    // A role limited to what somebody owns reads every schedule, and with it every group.
    let for_the_owned = [Grant {
        is_owned: true,
        ..allow("OnCallMember", &[])
    }];
    for (limit, grants, reads_all) in [
        ("labels", with_a_label, false),
        ("owned", for_the_owned, true),
    ] {
        let caller = scene.member(&grants).await?;
        let ours = scene.group(&[&scene.web]).await?;
        let shared = scene.group(&[&scene.web, &scene.security]).await?;
        let theirs = scene.group(&[&scene.security]).await?;
        let listed = scene.listed(&caller).await?;
        assert!(listed.is_superset(&these(&[&ours, &shared])), "{limit}");
        assert_eq!(listed.contains(&theirs), reads_all, "{limit}");

        // The security team's group is neither pointed at another schedule nor deleted.
        for (status, answer) in [
            scene.change(&caller, &theirs, &[&scene.web]).await?,
            scene.delete(&caller, &theirs).await?,
        ] {
            assert!(status.is_client_error(), "{limit} {status} {answer}");
        }
        assert_eq!(scene.follows(&theirs).await?, these(&[&scene.security]));
        // Nor do they add one for its schedule, which is not there for who may not read it.
        let body = json!({ "data": Scene::new_group(&scene.security) });
        let (status, answer) = server.ask(&caller, Method::POST, PATH, body).await?;
        let refusal = match reads_all {
            true => StatusCode::UNPROCESSABLE_ENTITY,
            false => StatusCode::BAD_REQUEST,
        };
        assert_eq!(status, refusal, "{limit} {answer}");

        // Their own are, as before.
        let (status, answer) = scene.change(&caller, &ours, &[&scene.web_too]).await?;
        assert_eq!(status, StatusCode::OK, "{limit} {answer}");
        assert_eq!(scene.follows(&ours).await?, these(&[&scene.web_too]));
        let made = Scene::new_group(&scene.web);
        let made = server.create(&caller, PATH, made).await?;
        for group in [&ours, &made, &shared] {
            let (status, answer) = scene.delete(&caller, group).await?;
            assert_eq!(status, StatusCode::OK, "{limit} {answer}");
            assert_eq!(scene.follows(group).await?, these(&[]), "{limit}");
        }
    }

    // A role over the whole project changes every group.
    let caller = scene.member(&[allow("OnCallMember", &[])]).await?;
    let theirs = scene.group(&[&scene.security]).await?;
    assert!(scene.listed(&caller).await?.contains(&theirs));
    let both = [scene.web.as_str(), scene.security.as_str()];
    let (status, answer) = scene.change(&caller, &theirs, &both).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(scene.follows(&theirs).await?, these(&both));
    let (status, answer) = scene.delete(&caller, &theirs).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(scene.follows(&theirs).await?, these(&[]));
    let made = Scene::new_group(&scene.security);
    server.create(&caller, PATH, made).await?;
    Ok(())
}
