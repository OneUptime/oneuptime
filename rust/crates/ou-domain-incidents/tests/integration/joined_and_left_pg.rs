//! Whoever joins the project, or another of its teams, is told once of each on-call policy that
//! pages them from now on; whoever leaves a team, of each that no longer does (Node's
//! `OnCallJoinNotices` and `OnCallLeaveNotices`).

use crate::on_call_world::{
    Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, PROJECT, TEAM,
};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::IdentityStore as _;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

const NOBODY: [(String, String); 0] = [];
/// The encryption secret of the world's server.
const SECRET: &str = "test-secret";

/// The service that the project's teams and memberships are written through, with the hooks that
/// the server has on them.
pub(crate) struct Teams(PgService);

impl Teams {
    pub(crate) fn of(world: &OnCallWorld) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        let postgres = ModelHookDeps::new().with_postgres(world.pool.clone());
        register_base_model_hooks(&mut hooks, &postgres)?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        let config = PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(world.pool.clone(), None));
        Ok(Self(PgService::new(executor, config)))
    }

    fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
        Ok(find_table(name).ok_or("no such table")?)
    }

    /// Puts `person` in `team`, or invites them to it. The membership.
    pub(crate) async fn add(
        &self,
        team: Uuid,
        person: Uuid,
        has_accepted: bool,
    ) -> TestResult<Uuid> {
        let membership = json!({
            "projectId": PROJECT,
            "teamId": team,
            "userId": person,
            "hasAcceptedInvitation": has_accepted,
        });
        let Value::Object(membership) = membership else {
            return Err("a membership has columns".into());
        };
        let props = InteractionProps::root();
        let created = self
            .0
            .create(Self::table("TeamMember")?, membership, &props, Vec::new())
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("the row has no ID")?)?)
    }

    /// Accepts the invitation `membership`.
    async fn accept(&self, membership: Uuid) -> TestResult {
        let accepted = Map::from_iter([("hasAcceptedInvitation".to_string(), json!(true))]);
        let props = InteractionProps::root();
        self.0
            .update_one_by_id(
                Self::table("TeamMember")?,
                membership,
                accepted,
                None,
                &props,
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        let props = InteractionProps::root();
        self.0
            .delete_one_by_id(Self::table(table)?, id, false, &props)
            .await?;
        Ok(())
    }
}

/// A rule that names these, and waits five minutes for them.
fn level<'a>(people: &'a [Uuid], teams: &'a [Uuid], schedules: &'a [Uuid]) -> Level<'a> {
    Level {
        people,
        teams,
        schedules,
        minutes: 5,
        ..Level::default()
    }
}

/// The schedule `name`, in which `person` is on call.
async fn on_call(world: &OnCallWorld, name: &str, person: Uuid) -> TestResult<Uuid> {
    let schedule = world.schedule(name, &[person]).await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = $2 WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .bind(person)
    .execute(&world.pool)
    .await?;
    Ok(schedule)
}

fn told(person: &str, subject: &str) -> (String, String) {
    (person.to_string(), subject.to_string())
}

/// The teams and schedules through which `person`'s on-call time is logged now; none of both for
/// a rule that names them.
async fn logged(
    world: &OnCallWorld,
    person: Uuid,
) -> TestResult<Vec<(Option<Uuid>, Option<Uuid>)>> {
    let logs = sqlx::query_as(
        r#"SELECT "teamId", "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyTimeLog"
           WHERE "userId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL
           ORDER BY "teamId" NULLS LAST, "onCallDutyPolicyScheduleId" NULLS LAST"#,
    )
    .bind(person)
    .fetch_all(&world.pool)
    .await?;
    Ok(logs)
}

#[tokio::test]
async fn whoever_accepts_an_invitation_is_told_which_policies_page_them_now() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    world.hear_of_policies(&[ADA, EVE]).await?;
    let teams = Teams::of(&world)?;
    let backend = world.team("Backend", &[]).await?;
    let support = world.team("Support", &[]).await?;
    let nights = on_call(&world, "Nights", EVE).await?;
    let payments = world
        .policy_of(
            "Payments",
            &[
                level(&[EVE], &[], &[]),
                level(&[BOB], &[], &[]),
                level(&[], &[backend], &[nights]),
            ],
        )
        .await?;
    world
        .policy_of("Search", &[level(&[], &[], &[nights])])
        .await?;

    // Nothing pages somebody who is only invited.
    let invitation = teams.add(backend, EVE, false).await?;
    teams.add(support, EVE, false).await?;
    assert_eq!(world.told_of_policies().await?, NOBODY);

    // One message for each policy, however many invitations that accepts and rules there are.
    teams.accept(invitation).await?;
    let to_payments = "You have been added to the on-call policy Payments";
    assert_eq!(
        world.told_of_policies().await?,
        [
            told("eve", to_payments),
            told("eve", "You have been added to the on-call policy Search")
        ]
    );
    let read = world.letters_to("eve").join("");
    for said in [
        "You have been ADDED to On-Call Policy: Payments",
        "Level 1 and Level 3",
        "You have joined the project, so this on-call policy pages you from now on. You are on call now on the roster of schedule Nights.",
        &format!("/dashboard/{PROJECT}/on-call-duty/policies/{payments}"),
    ] {
        assert!(read.contains(said), "{said} is not in {read}");
    }
    assert_eq!(
        logged(&world, EVE).await?,
        [
            (Some(backend), None),
            (None, Some(nights)),
            (None, Some(nights)),
            (None, None)
        ]
    );
    // An invitation accepted once more is no news.
    teams.accept(invitation).await?;
    assert_eq!(world.told_of_policies().await?, NOBODY);

    // A member who is put in another team hears of what only that team brings: Payments names Eve,
    // and Ada is in a team that Reports pages already.
    world
        .policy_of("Reports", &[level(&[], &[TEAM, support], &[])])
        .await?;
    let billing = world.team("Billing", &[]).await?;
    world
        .policy_of(
            "Refunds",
            &[level(&[], &[billing], &[]), level(&[EVE], &[billing], &[])],
        )
        .await?;
    teams.add(support, ADA, true).await?;
    assert_eq!(world.told_of_policies().await?, NOBODY);
    teams.add(billing, EVE, true).await?;
    let for_billing = "You have been added to the on-call policy Refunds for team Billing";
    assert_eq!(world.told_of_policies().await?, [told("eve", for_billing)]);
    let letters = world.letters_to("eve");
    let read = letters.last().ok_or("Eve has a letter")?;
    let because = "You have joined the team Billing, so this on-call policy pages you from now on.";
    assert!(read.contains(because), "{read}");
    assert!(!read.contains("Level 2"), "{read}");
    Ok(())
}

/// Single sign-on puts people in teams, and accepts their invitations, without the hooks.
#[tokio::test]
async fn whoever_signs_in_for_the_first_time_is_told_and_their_time_is_logged() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    world.hear_of_policies(&[EVE]).await?;
    let backend = world.team("Backend", &[]).await?;
    let support = world.team("Support", &[]).await?;
    let billing = world.team("Billing", &[]).await?;
    world
        .policy_of(
            "Payments",
            &[
                level(&[EVE], &[], &[]),
                level(&[], &[backend, support], &[]),
            ],
        )
        .await?;
    world
        .policy_of("Refunds", &[level(&[], &[billing], &[])])
        .await?;
    let store = PgIdentityStore::new(
        world.pool.clone(),
        &AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET),
    );
    let (project, eve) = (PROJECT.to_string(), EVE.to_string());

    let teams = [backend, support].map(|team| team.to_string());
    for _ in 0..2 {
        store
            .add_user_to_project_teams(&project, &eve, &teams)
            .await?;
    }
    let to_payments = "You have been added to the on-call policy Payments";
    assert_eq!(world.told_of_policies().await?, [told("eve", to_payments)]);
    let mut by_team = [backend, support];
    by_team.sort_unstable();
    let [first, second] = by_team;
    assert_eq!(
        logged(&world, EVE).await?,
        [(Some(first), None), (Some(second), None), (None, None)]
    );

    // Their provider puts them in another team later.
    let teams = [backend, billing].map(|team| team.to_string());
    store
        .add_user_to_project_teams(&project, &eve, &teams)
        .await?;
    let for_billing = "You have been added to the on-call policy Refunds for team Billing";
    assert_eq!(world.told_of_policies().await?, [told("eve", for_billing)]);

    // Whoever left and is invited again joins the project once more.
    world.leave_project(EVE).await?;
    world.add_to_team(billing, EVE, false).await?;
    for accepted in [1, 0] {
        assert_eq!(
            store
                .accept_pending_project_invitations(&project, &eve)
                .await?,
            accepted
        );
    }
    assert_eq!(
        world.told_of_policies().await?,
        [
            told("eve", to_payments),
            told("eve", "You have been added to the on-call policy Refunds")
        ]
    );
    Ok(())
}

#[tokio::test]
async fn whoever_leaves_a_team_is_told_which_policies_no_longer_page_them() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    world.hear_of_policies(&[ADA, BOB, CAT, DAN, EVE]).await?;
    let teams = Teams::of(&world)?;
    let backend = world.team("Backend", &[]).await?;
    let support = world.team("Support", &[]).await?;
    let nights = on_call(&world, "Nights", CAT).await?;
    let mut in_backend = Vec::new();
    for person in [ADA, BOB, CAT] {
        in_backend.push(teams.add(backend, person, true).await?);
        teams.add(support, person, true).await?;
    }
    let invited = teams.add(backend, EVE, false).await?;
    world
        .policy_of(
            "Payments",
            &[
                level(&[], &[backend], &[]),
                level(&[], &[support], &[nights]),
            ],
        )
        .await?;
    world
        .policy_of("Search", &[level(&[BOB], &[backend], &[])])
        .await?;
    world.told_of_policies().await?;

    // Payments pages all three through Support still, and Search names Bob.
    let [ada, bob, cat] = in_backend[..] else {
        return Err("three memberships".into());
    };
    for membership in [ada, bob, invited] {
        teams.delete("TeamMember", membership).await?;
    }
    let from_search = "You have been removed from the on-call policy Search for team Backend";
    assert_eq!(world.told_of_policies().await?, [told("ada", from_search)]);
    let read = world.letters_to("ada").join("");
    for said in [
        "You have been REMOVED from On-Call Policy: Search",
        "You are no longer a member of the team Backend, so this on-call policy no longer pages you.",
    ] {
        assert!(read.contains(said), "{said} is not in {read}");
    }

    // A team that is deleted takes its people out of it: Cat is in Backend still.
    teams.delete("Team", support).await?;
    let from_payments = "You have been removed from the on-call policy Payments for team Support";
    assert_eq!(
        world.told_of_policies().await?,
        [told("ada", from_payments), told("bob", from_payments)]
    );

    // Nothing reaches somebody who left the project with it.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1 AND "_id" <> $2"#)
        .bind(CAT)
        .bind(cat)
        .execute(&world.pool)
        .await?;
    teams.delete("TeamMember", cat).await?;
    assert_eq!(world.told_of_policies().await?, NOBODY);
    Ok(())
}
