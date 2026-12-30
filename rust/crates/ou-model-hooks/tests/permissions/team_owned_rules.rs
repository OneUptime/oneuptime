//! A rule teams own is changed only with the permissions of the teams that own it (Node's
//! `TeamOwnedRulePermission` and `RuleOwningTeams`). Each scene shows the refusal, with the row
//! it left as it was, and the request of somebody who may.

use crate::support::{Answer, TestResult, World};
use http::{Method, StatusCode};
use ou_model_hooks::team_owned_rules::TEAM_OWNED_WRITE_REASON;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const RULES: &str = "incident-owner-rule";
const OWNING_TEAMS: &str = "incident-owner-rule-owning-team";

/// What lets a team run the incident owner rules and say who owns them.
const RUNS_OWNER_RULES: [&str; 7] = [
    "ReadIncidentOwnerRule",
    "CreateIncidentOwnerRule",
    "EditIncidentOwnerRule",
    "DeleteIncidentOwnerRule",
    "ReadIncidentOwnerRuleOwningTeam",
    "CreateIncidentOwnerRuleOwningTeam",
    "DeleteIncidentOwnerRuleOwningTeam",
];

/// The incident owner rules of a world's project, as its database holds them.
struct Rules<'a>(&'a World);

impl Rules<'_> {
    /// A rule named `name` that `owners` own.
    async fn add(&self, name: &str, owners: &[Uuid]) -> TestResult<Uuid> {
        let project = self.0.project;
        let rule = self
            .0
            .row(
                "IncidentOwnerRule",
                json!({ "projectId": project, "name": name }),
            )
            .await?;
        for owner in owners {
            self.0
                .row(
                    "IncidentOwnerRuleOwningTeam",
                    json!({ "projectId": project, "incidentOwnerRuleId": rule, "teamId": owner }),
                )
                .await?;
        }
        Ok(rule)
    }

    /// The rule's name, while it is there.
    async fn name_of(&self, rule: Uuid) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "name" FROM "IncidentOwnerRule" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule)
        .fetch_optional(&self.0.pool)
        .await?)
    }

    /// Who owns the rule, by the row saying so.
    async fn owners_of(&self, rule: Uuid) -> TestResult<Vec<(Uuid, Uuid)>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "teamId" FROM "IncidentOwnerRuleOwningTeam"
               WHERE "incidentOwnerRuleId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule)
        .fetch_all(&self.0.pool)
        .await?)
    }

    /// The teams that own the rule.
    async fn teams_of(&self, rule: Uuid) -> TestResult<BTreeSet<Uuid>> {
        let owners = self.owners_of(rule).await?;
        Ok(owners.into_iter().map(|(_, team)| team).collect())
    }
}

fn rename(name: &str) -> Value {
    json!({ "data": { "name": name } })
}

fn assert_refused(answer: &Answer, message: &str) {
    assert_eq!(
        (answer.status, answer.message()),
        (StatusCode::UNPROCESSABLE_ENTITY, message)
    );
}

/// Why who owns a rule is not changed.
fn owning_teams_refusal(op: &str) -> String {
    format!("You do not have permission to {op} Teams own the incident owner rule it belongs to, so its owning teams are changed only with the permissions of the teams that own that incident owner rule, and none of them lets you do this. Ask a member of a team that owns it, or a Project Admin.")
}

#[tokio::test]
async fn a_rule_teams_own_is_changed_and_deleted_only_through_them() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let rules = Rules(&world);
    let owner = world.member(&RUNS_OWNER_RULES).await?;
    let other = world.member(&RUNS_OWNER_RULES).await?;
    let admin = world.member(&["ProjectAdmin"]).await?;
    let owned = rules.add("Page oversight", &[owner.team]).await?;
    let path = format!("{RULES}/{owned}");
    for (method, op) in [(Method::PUT, "update"), (Method::DELETE, "delete")] {
        let answer = world
            .ask(&other, method, &path, rename("Not theirs"))
            .await?;
        assert_refused(
            &answer,
            &format!("You do not have permission to {op} this incident owner rule. {TEAM_OWNED_WRITE_REASON}"),
        );
        assert_eq!(
            rules.name_of(owned).await?.as_deref(),
            Some("Page oversight")
        );
    }
    // Reading it is not narrowed, and a rule no team owns is everyone's who may change rules.
    let read = world
        .ask(
            &other,
            Method::POST,
            &format!("{path}/get-item"),
            json!({ "select": { "name": true } }),
        )
        .await?;
    assert_eq!(read.body["name"], json!("Page oversight"), "{read:?}");
    let free = rules.add("Anyone's", &[]).await?;
    let changed = world
        .ask(
            &other,
            Method::PUT,
            &format!("{RULES}/{free}"),
            rename("Still anyone's"),
        )
        .await?;
    assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
    assert_eq!(
        rules.name_of(free).await?.as_deref(),
        Some("Still anyone's")
    );

    for (who, name) in [(&admin, "By an admin"), (&owner, "By its owner")] {
        let changed = world.ask(who, Method::PUT, &path, rename(name)).await?;
        assert_eq!(changed.status, StatusCode::OK, "{name}: {changed:?}");
        assert_eq!(rules.name_of(owned).await?.as_deref(), Some(name));
    }
    let deleted = world.ask(&owner, Method::DELETE, &path, json!({})).await?;
    assert_eq!(deleted.status, StatusCode::OK, "{deleted:?}");
    assert_eq!(rules.name_of(owned).await?, None);
    Ok(())
}

#[tokio::test]
async fn who_owns_a_rule_is_changed_only_through_its_owners() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let rules = Rules(&world);
    let owner = world.member(&RUNS_OWNER_RULES).await?;
    let other = world.member(&RUNS_OWNER_RULES).await?;
    let rule = rules.add("Owned", &[owner.team]).await?;
    let add_other = json!({ "data": {
        "incidentOwnerRuleId": rule, "teamId": other.team, "projectId": world.project,
    }});
    let added = world
        .ask(&other, Method::POST, OWNING_TEAMS, add_other.clone())
        .await?;
    assert_refused(
        &added,
        &owning_teams_refusal("create Incident Owner Rule Owning Team."),
    );
    let owners = rules.owners_of(rule).await?;
    let (row, _) = owners.first().ok_or("the rule has no owner")?;
    let row_path = format!("{OWNING_TEAMS}/{row}");
    let removed = world
        .ask(&other, Method::DELETE, &row_path, json!({}))
        .await?;
    assert_refused(
        &removed,
        &owning_teams_refusal("delete this incident owner rule owning team."),
    );
    assert_eq!(rules.teams_of(rule).await?, BTreeSet::from([owner.team]));

    // Nobody turns the row into another team's.
    let admin = world.member(&["ProjectAdmin"]).await?;
    for who in [&other, &owner, &admin] {
        let another = json!({ "data": { "teamId": other.team } });
        let moved = world.ask(who, Method::PUT, &row_path, another).await?;
        assert!(moved.status.is_client_error(), "{moved:?}");
    }
    assert_eq!(rules.teams_of(rule).await?, BTreeSet::from([owner.team]));

    // Its owner hands it on, and then no longer changes it.
    let added = world
        .ask(&owner, Method::POST, OWNING_TEAMS, add_other)
        .await?;
    assert_eq!(added.status, StatusCode::OK, "{added:?}");
    let removed = world
        .ask(&owner, Method::DELETE, &row_path, json!({}))
        .await?;
    assert_eq!(removed.status, StatusCode::OK, "{removed:?}");
    assert_eq!(rules.teams_of(rule).await?, BTreeSet::from([other.team]));
    let changed = world
        .ask(
            &owner,
            Method::PUT,
            &format!("{RULES}/{rule}"),
            rename("No longer"),
        )
        .await?;
    assert_eq!(
        changed.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{changed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_teams_picked_on_a_rules_form_own_it() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let rules = Rules(&world);
    let member = world.member(&RUNS_OWNER_RULES).await?;
    let (first, second) = (world.member(&[]).await?.team, world.member(&[]).await?.team);
    // The rule adds something, as the form asks of a new one: owners inherited from monitors.
    let form = |name: &str, teams: Value| {
        json!({
            "data": { "name": name, "projectId": world.project, "inheritOwnersFromMonitors": true },
            "miscDataProps": { "owningTeams": teams },
        })
    };

    // A pick the person may not make saves nothing.
    let no_owning_teams = world
        .member(&["ReadIncidentOwnerRule", "CreateIncidentOwnerRule"])
        .await?;
    for (who, teams) in [
        (&no_owning_teams, json!([first])),
        (&member, json!([first, second])),
    ] {
        let refused = world
            .ask(who, Method::POST, RULES, form("Refused", teams))
            .await?;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{refused:?}"
        );
    }
    let no_id = world
        .ask(&member, Method::POST, RULES, form("Refused", json!(["us"])))
        .await?;
    assert_eq!(
        (no_id.status, no_id.message()),
        (
            StatusCode::BAD_REQUEST,
            "Owning teams must be a list of team IDs."
        )
    );
    assert_eq!(world.count("IncidentOwnerRule").await?, 0);

    // With a team of the person's own among them, all of them own it from the start.
    let teams = json!([first, member.team, second]);
    let created = world
        .ask(&member, Method::POST, RULES, form("Ours", teams))
        .await?;
    assert_eq!(created.status, StatusCode::OK, "{created:?}");
    let rule = created.id()?;
    assert_eq!(
        rules.teams_of(rule).await?,
        BTreeSet::from([first, member.team, second])
    );

    // A save without the list leaves who owns it alone; with it, they are the list.
    let path = format!("{RULES}/{rule}");
    let renamed = world
        .ask(&member, Method::PUT, &path, rename("Renamed"))
        .await?;
    assert_eq!(renamed.status, StatusCode::OK, "{renamed:?}");
    assert_eq!(rules.teams_of(rule).await?.len(), 3);
    // An edit sends what it changes, and the teams picked, never the project.
    let edit = json!({
        "data": { "name": "Handed on" },
        "miscDataProps": { "owningTeams": [first] },
    });
    let handed_on = world.ask(&member, Method::PUT, &path, edit).await?;
    assert_eq!(handed_on.status, StatusCode::OK, "{handed_on:?}");
    assert_eq!(rules.teams_of(rule).await?, BTreeSet::from([first]));
    assert_eq!(rules.name_of(rule).await?.as_deref(), Some("Handed on"));
    Ok(())
}
