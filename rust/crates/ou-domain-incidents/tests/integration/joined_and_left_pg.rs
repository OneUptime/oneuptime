//! Whoever joins the project, or another of its teams, is told once of each on-call policy that
//! pages them from now on; whoever leaves a team, of each that no longer does (Node's
//! `OnCallJoinNotices` and `OnCallLeaveNotices`).

use crate::on_call_world::{
    without_links, Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, PROJECT, TEAM,
};
use crate::schedule_handoff_pg::{said_of, Said};
use chrono::{DateTime, Duration, DurationRound, SecondsFormat, Utc};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::IdentityStore as _;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{
    WorkspaceAccount, WorkspaceMessaging, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_incidents::node_dates::dates_in_timezones;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::workspace_message_time::date_and_time_in_zone;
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
    pub(crate) async fn accept(&self, membership: Uuid) -> TestResult {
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

/// The schedule `name`, in which `on_call` has the shift until `until` and `next` the one after.
async fn shift(
    world: &OnCallWorld,
    name: &str,
    [on_call, next]: [Uuid; 2],
    until: DateTime<Utc>,
) -> TestResult<Uuid> {
    let schedule = world.schedule(name, &[on_call, next]).await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "currentUserIdOnRoster" = $2, "nextUserIdOnRoster" = $3,
               "rosterHandoffAt" = $4, "rosterNextStartAt" = $4
           WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .bind(on_call)
    .bind(next)
    .bind(until)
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

/// Eve was only invited while she has the shift of one schedule and the next one of another: the
/// channels of the policies that page them heard that nobody is paged. They hear once that she
/// joined, and nothing of a team she joins later.
#[tokio::test]
async fn a_policys_channels_are_told_who_joined_the_project_during_their_shift() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let account = WorkspaceAccount {
        id: "U0EVE".to_string(),
        name: Some("eve.curie".to_string()),
        connected_as: None,
    };
    let channels = Arc::new(RecordedChannels::connected_to(
        vec![WorkspaceType::Slack, WorkspaceType::Mattermost],
        vec![(EVE.to_string(), WorkspaceType::Slack, account)],
    ));
    world
        .chats
        .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
    let teams = Teams::of(&world)?;
    let backend = world.team("Backend", &[]).await?;
    let support = world.team("Support", &[]).await?;
    let until = (Utc::now() + Duration::days(2)).duration_trunc(Duration::minutes(1))?;
    let primary = shift(&world, "Primary", [EVE, BOB], until).await?;
    let secondary = shift(&world, "Secondary", [BOB, EVE], until).await?;
    // Who has the next shift of this one is told at the hand-off, which is due.
    let ended = shift(&world, "Nights", [EVE, BOB], Utc::now()).await?;
    let mut policies = Vec::new();
    for (name, schedules) in [
        // Two of its rules page the shift.
        ("Payments", vec![primary, primary]),
        ("Search", vec![secondary]),
        ("Reports", vec![ended]),
    ] {
        let each: Vec<[Uuid; 1]> = schedules.into_iter().map(|schedule| [schedule]).collect();
        let levels: Vec<Level<'_>> = each.iter().map(|one| level(&[], &[], one)).collect();
        policies.push(world.policy_of(name, &levels).await?);
    }
    let [payments, search, reports] = policies[..] else {
        return Err("three policies".into());
    };

    let invitation = teams.add(backend, EVE, false).await?;
    world.told_of_policies().await?;
    assert_eq!(channels.take(), []);
    teams.accept(invitation).await?;
    world.told_of_policies().await?;
    let posted = channels.take();

    let at = until.to_rfc3339_opts(SecondsFormat::Secs, true);
    let in_slack = format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}");
    let elsewhere = date_and_time_in_zone(until, Some("UTC"), Utc::now()).into_string();
    let on_call = |eve: &str, until: &str| {
        format!("📞 {eve} has joined the project and is now on call for Payments until {until}")
    };
    let is_next = |eve: &str, from: &str| {
        format!("➡️ {eve} has joined the project and is next on call for Search, from {from}.")
    };
    let (now_kind, next_kind) = (
        WorkspaceUpdateKind::OnCallNow,
        WorkspaceUpdateKind::OnCallNext,
    );
    // A channel hears it in the words its rules chose: with who takes over then or without, and
    // with Eve mentioned or named.
    let mut expected: Vec<Said> = Vec::new();
    for (wants_next, then) in [(true, ", then Bob Kahn."), (false, ".")] {
        for (is_mentioned, eve) in [(true, "<@U0EVE>"), (false, "@eve.curie")] {
            expected.push((
                vec![now_kind],
                wants_next.then(|| vec![next_kind]),
                (!wants_next).then(|| vec![next_kind]),
                Some(is_mentioned),
                on_call(eve, &in_slack) + then,
                on_call("Eve Curie", &elsewhere) + then,
            ));
        }
    }
    let said = |policy: Uuid| -> Vec<Said> {
        said_of(&posted, policy)
            .into_iter()
            .map(|(wanted, also, not, mentioning, slack, mattermost)| {
                let [slack, mattermost] = [slack, mattermost].map(|words| without_links(&words));
                (wanted, also, not, mentioning, slack, mattermost)
            })
            .collect()
    };
    assert_eq!(said(payments), expected);
    let next: Said = (
        vec![next_kind],
        None,
        None,
        None,
        is_next("@eve.curie", &in_slack),
        is_next("Eve Curie", &elsewhere),
    );
    assert_eq!(said(search), [next]);
    assert_eq!(said(reports), []);

    // Each policy's feed says it too.
    let in_feed = dates_in_timezones(until, &["UTC"], true).join("");
    for (policy, says) in [
        (
            payments,
            vec![on_call("**Eve Curie**", &in_feed) + ", then **Bob Kahn**."],
        ),
        (search, vec![is_next("**Eve Curie**", &in_feed)]),
        (reports, Vec::new()),
    ] {
        let entries: Vec<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "OnCallDutyPolicyFeed"
               WHERE "onCallDutyPolicyId" = $1 AND "onCallDutyPolicyFeedEventType" = 'RosterHandoff'"#,
        )
        .bind(policy)
        .fetch_all(&world.pool)
        .await?;
        let entries: Vec<String> = entries.iter().map(|entry| without_links(entry)).collect();
        assert_eq!(entries, says);
    }

    // Every page reached Eve before she joined another team.
    teams.add(support, EVE, true).await?;
    world.told_of_policies().await?;
    assert_eq!(channels.take(), []);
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

/// Leaving a team and joining the next are two changes to the server (#20892).
#[tokio::test]
async fn whoever_moves_to_another_team_is_told_which_policies_page_them_there() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    world.hear_of_policies(&[ADA]).await?;
    let teams = Teams::of(&world)?;
    let backend = world.team("Backend", &[]).await?;
    let support = world.team("Support", &[]).await?;
    let in_backend = teams.add(backend, ADA, true).await?;
    world
        .policy_of(
            "Payments",
            &[level(&[], &[backend], &[]), level(&[], &[support], &[])],
        )
        .await?;
    world
        .policy_of("Search", &[level(&[], &[backend], &[])])
        .await?;
    world.told_of_policies().await?;

    teams.delete("TeamMember", in_backend).await?;
    assert_eq!(world.told_of_policies_at_once().await?, NOBODY);
    teams.add(support, ADA, true).await?;
    let to_payments = "You have been added to the on-call policy Payments for team Support";
    let from_search = "You have been removed from the on-call policy Search for team Backend";
    assert_eq!(
        world.told_of_policies().await?,
        [told("ada", to_payments), told("ada", from_search)]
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
