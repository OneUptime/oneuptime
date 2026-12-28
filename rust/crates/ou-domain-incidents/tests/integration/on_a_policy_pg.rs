//! Whoever an escalation rule pages from now on, because they, a team of theirs or a schedule
//! they are on call in was added to it, is told so through their notification settings; and
//! whoever it no longer pages, once one of them is taken out (Node's
//! `OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService` and
//! `OnCallDutyPolicyEscalationRuleScheduleService`). Whoever is on the rule already is not added a
//! second time, nor told so; and a rule is given nothing that names nobody.

use crate::on_call_world::{
    api_key, signed_in, Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT,
};
use ou_notifications::email::EmailError;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

const PEOPLE: &str = "OnCallDutyPolicyEscalationRuleUser";
const TEAMS: &str = "OnCallDutyPolicyEscalationRuleTeam";
const SCHEDULES: &str = "OnCallDutyPolicyEscalationRuleSchedule";
const NOBODY: [(String, String); 0] = [];

/// A rule of the policy "Payments".
struct Rule<'a> {
    world: &'a OnCallWorld,
    policy: Uuid,
    id: Uuid,
}

impl<'a> Rule<'a> {
    /// The one rule of a policy that has one.
    async fn of(world: &'a OnCallWorld) -> TestResult<Self> {
        let [rule] = Self::levels(world).await?;
        Ok(rule)
    }

    /// Those of a policy that has several, which page nobody yet. Everybody but Fay is emailed at
    /// once when a policy pages them from now on, and when it no longer does.
    async fn levels<const N: usize>(world: &'a OnCallWorld) -> TestResult<[Self; N]> {
        world.hear_of_policies(&[ADA, BOB, CAT, DAN, EVE]).await?;
        let level = Level {
            minutes: 5,
            ..Level::default()
        };
        let policy = world.policy_of("Payments", &[level; N]).await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1
               ORDER BY "order""#,
        )
        .bind(policy)
        .fetch_all(&world.pool)
        .await?;
        let rules: Vec<Self> = ids
            .into_iter()
            .map(|id| Self { world, policy, id })
            .collect();
        rules.try_into().map_err(|_| "a rule is missing".into())
    }

    /// A row of the rule: the person, team or schedule it names.
    fn row(&self, names: Value) -> Value {
        let mut row = json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": self.policy,
            "onCallDutyPolicyEscalationRuleId": self.id,
        });
        if let (Some(row), Value::Object(names)) = (row.as_object_mut(), names) {
            row.extend(names);
        }
        row
    }

    async fn add(&self, table: &str, names: Value) -> TestResult<Uuid> {
        self.world.create_row(table, self.row(names)).await
    }

    async fn add_schedule(&self, schedule: Uuid) -> TestResult<Uuid> {
        let names = json!({ "onCallDutyPolicyScheduleId": schedule });
        self.add(SCHEDULES, names).await
    }

    /// Why the rule does not take a row.
    async fn refused(&self, table: &str, names: Value) -> TestResult<String> {
        match self.add(table, names).await {
            Ok(id) => Err(format!("{table} holds a second row, {id}").into()),
            Err(refusal) => Ok(refusal.to_string()),
        }
    }

    /// Whom the jobs that wait emailed what.
    async fn told(&self) -> TestResult<Vec<(String, String)>> {
        self.world.told_of_policies().await
    }

    /// How many entries the policy's feed has, which its channels are told too.
    async fn entries(&self) -> TestResult<i64> {
        let entries =
            r#"SELECT count(*) FROM "OnCallDutyPolicyFeed" WHERE "onCallDutyPolicyId" = $1"#;
        Ok(sqlx::query_scalar(entries)
            .bind(self.policy)
            .fetch_one(&self.world.pool)
            .await?)
    }

    /// Writes with SQL of its own.
    async fn run(&self, sql: &'static str, id: Uuid) -> TestResult {
        sqlx::query(sql).bind(id).execute(&self.world.pool).await?;
        Ok(())
    }
}

fn email(person: &str, subject: &str) -> (String, String) {
    (person.to_string(), subject.to_string())
}

#[tokio::test]
async fn whomever_a_rule_did_not_page_before_is_told_when_it_does() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;

    rule.add(PEOPLE, json!({ "userId": ADA })).await?;
    let added = "You have been added to the on-call policy Payments";
    assert_eq!(rule.told().await?, [email("ada", added)]);
    let read = world.letters_to("ada").join("");
    for said in [
        "You have been ADDED to On-Call Policy: Payments",
        "Level 1",
        "You have been added to the on-call policy escalation rule.",
        &format!("/dashboard/{PROJECT}/on-call-duty/policies/{}", rule.policy),
    ] {
        assert!(read.contains(said), "{said} is not in {read}");
    }

    // Ada is named already, Fay turned these emails off, and Eve has not accepted yet.
    let backend = world.team("Backend", &[ADA, BOB, FAY]).await?;
    world.add_to_team(backend, EVE, false).await?;
    rule.add(TEAMS, json!({ "teamId": backend })).await?;
    let for_backend = "You have been added to the on-call policy Payments for team Backend";
    assert_eq!(rule.told().await?, [email("bob", for_backend)]);

    // Whoever is on call in a schedule, unless the rule pages them in any way.
    let nights = world.schedule("Nights", &[BOB, CAT]).await?;
    rule.add_schedule(nights).await?;
    assert_eq!(rule.told().await?, NOBODY);
    let days = world.schedule("Days", &[CAT, DAN]).await?;
    rule.add_schedule(days).await?;
    let for_days = "You have been added to the on-call policy Payments for schedule Days";
    assert_eq!(rule.told().await?, [email("cat", for_days)]);

    // The backup of a rotation, Dan here, is not told: it is their turn only once the shift moves.
    let weekends = world.schedule("Weekends", &[CAT, DAN]).await?;
    let next = json!({ "onCallDutyPolicyScheduleId": weekends, "pageNextInRotation": true });
    rule.add(SCHEDULES, next).await?;
    assert_eq!(rule.told().await?, NOBODY);

    // Being on call ends; being named does not, which is news to Cat.
    rule.add(PEOPLE, json!({ "userId": CAT })).await?;
    assert_eq!(rule.told().await?, [email("cat", added)]);

    // Nothing pages Eve before she joins: she is told nothing, and no time of hers is logged.
    rule.add(PEOPLE, json!({ "userId": EVE })).await?;
    assert_eq!(rule.told().await?, NOBODY);
    let logged: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 ORDER BY "userId""#,
    )
    .bind(rule.id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(logged, [ADA, BOB, CAT, FAY]);
    Ok(())
}

#[tokio::test]
async fn whomever_nothing_on_a_rule_pages_any_more_is_told_once() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let backend = world.team("Backend", &[ADA, BOB]).await?;
    let nights = world.schedule("Nights", &[BOB, CAT]).await?;
    let weekends = world.schedule("Weekends", &[CAT, DAN]).await?;
    let ada = rule.add(PEOPLE, json!({ "userId": ADA })).await?;
    let team = rule.add(TEAMS, json!({ "teamId": backend })).await?;
    let on_call = rule.add_schedule(nights).await?;
    let next = json!({ "onCallDutyPolicyScheduleId": weekends, "pageNextInRotation": true });
    let backup = rule.add(SCHEDULES, next).await?;
    rule.told().await?;

    // Ada is in the team still.
    world.delete(PEOPLE, ada).await?;
    assert_eq!(rule.told().await?, NOBODY);
    // Bob is on call still.
    world.delete(TEAMS, team).await?;
    let for_team = "You have been removed from the on-call policy Payments for team Backend";
    assert_eq!(rule.told().await?, [email("ada", for_team)]);
    let read = world.letters_to("ada").join("");
    for said in [
        "You have been REMOVED from On-Call Policy: Payments",
        "You have been removed from the on-call policy escalation rule for team Backend.",
    ] {
        assert!(read.contains(said), "{said} is not in {read}");
    }
    world.delete(SCHEDULES, on_call).await?;
    let for_nights = "You have been removed from the on-call policy Payments for schedule Nights";
    assert_eq!(rule.told().await?, [email("bob", for_nights)]);
    // Nobody was told of the backup's turn.
    world.delete(SCHEDULES, backup).await?;
    assert_eq!(rule.told().await?, NOBODY);

    // A deleted rule pages nobody any more: somebody named in two ways hears it once.
    rule.add(PEOPLE, json!({ "userId": ADA })).await?;
    rule.add(PEOPLE, json!({ "userId": DAN })).await?;
    rule.add(TEAMS, json!({ "teamId": backend })).await?;
    rule.told().await?;
    world
        .delete("OnCallDutyPolicyEscalationRule", rule.id)
        .await?;
    let removed = "You have been removed from the on-call policy Payments";
    assert_eq!(
        rule.told().await?,
        [
            email("ada", for_team),
            email("bob", for_team),
            email("dan", removed)
        ]
    );
    Ok(())
}

/// #20892: they are on the policy as long as one of its levels pages them, and are told once none
/// does any more.
#[tokio::test]
async fn whomever_another_level_still_pages_is_not_told_that_they_were_removed() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let [first, second, third] = Rule::levels(&world).await?;
    let backend = world.team("Backend", &[BOB]).await?;
    let nights = world.schedule("Nights", &[CAT, DAN]).await?;
    let mut on_second = Vec::new();
    for (table, names) in [
        (PEOPLE, json!({ "userId": ADA })),
        (TEAMS, json!({ "teamId": backend })),
        (SCHEDULES, json!({ "onCallDutyPolicyScheduleId": nights })),
    ] {
        first.add(table, names.clone()).await?;
        on_second.push((table, second.add(table, names.clone()).await?));
        third.add(table, names).await?;
    }
    // The first level pages Ada by her name, and Dan is on this one alone.
    let support = world.team("Support", &[ADA, DAN]).await?;
    let team = second.add(TEAMS, json!({ "teamId": support })).await?;
    first.told().await?;

    for (table, row) in on_second {
        world.delete(table, row).await?;
        assert_eq!(first.told().await?, NOBODY, "{table}");
    }
    let removed = "You have been removed from the on-call policy Payments";
    world.delete(TEAMS, team).await?;
    let for_support = format!("{removed} for team Support");
    assert_eq!(first.told().await?, [email("dan", &for_support)]);
    let levels = "OnCallDutyPolicyEscalationRule";
    world.delete(levels, third.id).await?;
    assert_eq!(first.told().await?, NOBODY);

    world.delete(levels, first.id).await?;
    assert_eq!(
        first.told().await?,
        [
            email("ada", removed),
            email("bob", &format!("{removed} for team Backend")),
            email("cat", &format!("{removed} for schedule Nights")),
        ]
    );
    Ok(())
}

/// Moving somebody is two changes to the server, and either may come first. They are told of the
/// level that pages them now, and of nothing else.
#[tokio::test]
async fn whoever_is_moved_to_another_level_is_told_of_that_one_alone() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let [first, second] = Rule::levels(&world).await?;
    let backend = world.team("Backend", &[BOB]).await?;
    let nights = world.schedule("Nights", &[CAT, DAN]).await?;
    for (table, names, person) in [
        (PEOPLE, json!({ "userId": ADA }), "ada"),
        (TEAMS, json!({ "teamId": backend }), "bob"),
        (
            SCHEDULES,
            json!({ "onCallDutyPolicyScheduleId": nights }),
            "cat",
        ),
    ] {
        let on_first = first.add(table, names.clone()).await?;
        let added = first.told().await?;
        assert_eq!(added.len(), 1, "{added:?}");

        // Taken off the first level, then put on the second.
        world.delete(table, on_first).await?;
        assert_eq!(world.told_of_policies_at_once().await?, NOBODY, "{table}");
        let on_second = second.add(table, names.clone()).await?;
        assert_eq!(first.told().await?, added, "{table}");
        let read = world.letters_to(person).pop().unwrap_or_default();
        assert!(read.contains("Level 2"), "{read}");

        // Put on the first again, then taken off the second.
        first.add(table, names).await?;
        assert_eq!(first.told().await?, added, "{table}");
        world.delete(table, on_second).await?;
        assert_eq!(first.told().await?, NOBODY, "{table}");
    }

    // Whoever has left the project by the time they would be told is told nothing.
    let dan = first.add(PEOPLE, json!({ "userId": DAN })).await?;
    first.told().await?;
    world.delete(PEOPLE, dan).await?;
    assert_eq!(world.told_of_policies_at_once().await?, NOBODY);
    world.leave_project(DAN).await?;
    assert_eq!(first.told().await?, NOBODY);
    Ok(())
}

/// Neither delete of the two knows of the other, and the later one is what ends her pages.
#[tokio::test]
async fn whoever_two_rows_page_that_go_at_the_same_moment_is_told_once() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let backend = world.team("Backend", &[ADA]).await?;
    for _ in 0..3 {
        let by_name = rule.add(PEOPLE, json!({ "userId": ADA })).await?;
        let by_team = rule.add(TEAMS, json!({ "teamId": backend })).await?;
        rule.told().await?;
        let (one, other) =
            tokio::join!(world.delete(PEOPLE, by_name), world.delete(TEAMS, by_team));
        one?;
        other?;
        let told = rule.told().await?;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, "ada");
    }
    Ok(())
}

/// The mail server does not answer for some of them: that holds up nobody else, and they hear of it
/// once it does, of what is still so.
#[tokio::test]
async fn whoever_could_not_be_told_of_a_rule_is_told_by_a_later_run() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let backend = world.team("Backend", &[ADA, BOB]).await?;
    let away = || EmailError::Transport("The mail server did not answer.".to_string());
    for person in ["ada", "cat"] {
        world.mail.refuse_to(person, Some(away));
    }
    let team = rule.add(TEAMS, json!({ "teamId": backend })).await?;
    let cat = rule.add(PEOPLE, json!({ "userId": CAT })).await?;

    // Whom it is about, and then each of them.
    assert_eq!(world.run_owed().await?, Vec::<String>::new());
    let for_backend = "You have been added to the on-call policy Payments for team Backend";
    for _ in 0..2 {
        assert_eq!(world.run_owed().await?.len(), 2);
        assert_eq!(world.mail.sent(), [email("bob", for_backend)]);
    }
    // By then the rule does not page Cat any more.
    world.delete(PEOPLE, cat).await?;
    for person in ["ada", "cat"] {
        world.mail.refuse_to(person, None);
    }
    let removed = "You have been removed from the on-call policy Payments";
    assert_eq!(
        rule.told().await?,
        [email("ada", for_backend), email("cat", removed)]
    );
    assert_eq!(rule.told().await?, NOBODY);

    // The same of what a rule no longer pages them for.
    world.mail.refuse_to("ada", Some(away));
    world.mail.empty();
    world.delete(TEAMS, team).await?;
    assert_eq!(world.run_owed().await?, Vec::<String>::new());
    assert_eq!(world.run_owed().await?.len(), 1);
    let for_backend = "You have been removed from the on-call policy Payments for team Backend";
    assert_eq!(world.mail.sent(), [email("bob", for_backend)]);
    world.mail.refuse_to("ada", None);
    assert_eq!(rule.told().await?, [email("ada", for_backend)]);
    assert_eq!(rule.told().await?, NOBODY);
    Ok(())
}

/// A person, a team and each of the two ways to page a schedule are on a rule once (#18108). The
/// refusal names the rule, the policy and who it is.
#[tokio::test]
async fn whoever_is_on_a_rule_already_is_refused_by_name_and_not_told_again() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let backend = world.team("Backend", &[BOB]).await?;
    let nights = world.schedule("Nights", &[CAT, DAN]).await?;
    let on_call = json!({ "onCallDutyPolicyScheduleId": nights });
    let next = json!({ "onCallDutyPolicyScheduleId": nights, "pageNextInRotation": true });
    for (table, names, already) in [
        (
            PEOPLE,
            json!({ "userId": ADA }),
            "Ada Lovelace already, so they were not added again.",
        ),
        (
            TEAMS,
            json!({ "teamId": backend }),
            r#"the team "Backend" already, so it was not added again."#,
        ),
        (
            SCHEDULES,
            on_call,
            r#"whoever is on call in the on-call schedule "Nights" already, so the schedule was not added again."#,
        ),
        (
            SCHEDULES,
            next,
            r#"the next person in the rotation of the on-call schedule "Nights" already, so the schedule was not added again."#,
        ),
    ] {
        rule.add(table, names.clone()).await?;
        rule.told().await?;
        let entries = rule.entries().await?;
        let refusal = format!(
            r#"The escalation rule "Level 1" of the on-call policy "Payments" pages {already}"#
        );
        assert_eq!(rule.refused(table, names).await?, refusal);
        assert_eq!(rule.told().await?, NOBODY, "{table}");
        assert_eq!(rule.entries().await?, entries, "{table}");
    }
    Ok(())
}

/// A row that names no person, team or schedule would page nobody, and is not added.
#[tokio::test]
async fn a_row_of_a_rule_says_whom_it_pages() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    for (table, column, called) in [
        (PEOPLE, "userId", "User ID"),
        (TEAMS, "teamId", "Team ID"),
        (
            SCHEDULES,
            "onCallDutyPolicyScheduleId",
            "On-Call Schedule ID",
        ),
    ] {
        let asked = format!("{column} is required. Fill in {called}, then try again.");
        for caller in [signed_in(ADA), api_key()] {
            for names in [json!({}), json!({ column: null }), json!({ column: "" })] {
                let row = rule.row(names.clone());
                let refused = world.create_row_as(table, row, &caller).await;
                let refused = refused.map_err(|refusal| refusal.to_string());
                assert_eq!(refused, Err(asked.clone()), "{table}: {names}");
            }
        }
    }
    assert_eq!(rule.entries().await?, 0);
    assert_eq!(rule.told().await?, NOBODY);
    Ok(())
}

/// Somebody only invited is called what the project calls them, never by the name of an account it
/// may not see; and what has no name is told without one.
#[tokio::test]
async fn a_refusal_names_whoever_is_on_a_rule_as_the_project_knows_them() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let backend = world.team("Backend", &[BOB]).await?;
    world.add_to_team(backend, EVE, false).await?;
    let (eve, team) = (json!({ "userId": EVE }), json!({ "teamId": backend }));
    rule.add(PEOPLE, eve.clone()).await?;
    rule.add(TEAMS, team.clone()).await?;

    let invited =
        r#"UPDATE "TeamMember" SET "inviteeEmail" = 'e.curie@example.org' WHERE "userId" = $1"#;
    rule.run(invited, EVE).await?;
    let pages = r#"The escalation rule "Level 1" of the on-call policy "Payments" pages"#;
    assert_eq!(
        rule.refused(PEOPLE, eve.clone()).await?,
        format!("{pages} e.curie@example.org already, so they were not added again.")
    );
    let named = r#"UPDATE "TeamMember" SET "inviteeName" = 'Eve of Sales' WHERE "userId" = $1"#;
    rule.run(named, EVE).await?;
    // A rule without a name is called by its level.
    let unnamed =
        r#"UPDATE "OnCallDutyPolicyEscalationRule" SET "name" = ' ', "order" = 2 WHERE "_id" = $1"#;
    rule.run(unnamed, rule.id).await?;
    let pages = r#"The escalation rule "Level 2" of the on-call policy "Payments" pages"#;
    assert_eq!(
        rule.refused(PEOPLE, eve).await?,
        format!("{pages} Eve of Sales already, so they were not added again.")
    );

    let unnamed = r#"UPDATE "Team" SET "name" = ' ' WHERE "_id" = $1"#;
    rule.run(unnamed, backend).await?;
    assert_eq!(
        rule.refused(TEAMS, team).await?,
        format!("{pages} this team already, so it was not added again.")
    );
    Ok(())
}

/// Two adds at the same moment both find nobody there. The index takes one of them, and the other
/// is refused as if it had come later.
#[tokio::test]
async fn an_add_that_loses_to_another_is_refused_in_the_same_words() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Rule::of(&world).await?;
    let mut other = world.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
               ("version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(PROJECT)
    .bind(rule.policy)
    .bind(rule.id)
    .bind(ADA)
    .execute(&mut *other)
    .await?;
    // The other is there once this one is past its check, and waits to write its row.
    let other_wins = async {
        let waits = r#"SELECT EXISTS (SELECT 1 FROM "pg_stat_activity"
            WHERE "datname" = current_database() AND "wait_event_type" = 'Lock')"#;
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(&world.pool)
            .await?
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        other.commit().await
    };
    let other_wins = tokio::time::timeout(Duration::from_secs(30), other_wins);
    let (refused, won) = tokio::join!(rule.refused(PEOPLE, json!({ "userId": ADA })), other_wins);
    won??;
    assert_eq!(
        refused?,
        r#"The escalation rule "Level 1" of the on-call policy "Payments" pages Ada Lovelace already, so they were not added again."#
    );
    assert_eq!(rule.told().await?, NOBODY);
    assert_eq!(rule.entries().await?, 0);
    Ok(())
}
