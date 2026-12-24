//! Whoever an escalation rule pages from now on, because they, a team of theirs or a schedule
//! they are on call in was added to it, is told so through their notification settings; and
//! whoever it no longer pages, once one of them is taken out (Node's
//! `OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService` and
//! `OnCallDutyPolicyEscalationRuleScheduleService`).

use crate::on_call_world::{Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use uuid::Uuid;

const PEOPLE: &str = "OnCallDutyPolicyEscalationRuleUser";
const TEAMS: &str = "OnCallDutyPolicyEscalationRuleTeam";
const SCHEDULES: &str = "OnCallDutyPolicyEscalationRuleSchedule";
const TELL: &str = "OnCallDutyPolicy:TellAddedOrRemoved";
const NOBODY: [(String, String); 0] = [];

/// The one rule of the policy "Payments".
struct Rule<'a> {
    world: &'a OnCallWorld,
    policy: Uuid,
    id: Uuid,
}

impl<'a> Rule<'a> {
    /// Everybody but Fay is emailed at once when a policy pages them from now on, and when it no
    /// longer does.
    async fn of(world: &'a OnCallWorld) -> TestResult<Self> {
        for person in [ADA, BOB, CAT, DAN, EVE] {
            let settings = format!(
                r#"INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
                   VALUES (1, '{PROJECT}', '{person}', false);
                   INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
                   VALUES (1, '{PROJECT}', '{person}', 'When user is added to on-call policy', true),
                          (1, '{PROJECT}', '{person}', 'When user is removed from on-call policy', true);"#
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(settings))
                .execute(&world.pool)
                .await?;
        }
        let level = Level {
            minutes: 5,
            ..Level::default()
        };
        let policy = world.policy_of("Payments", &[level]).await?;
        let id = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
        )
        .bind(policy)
        .fetch_one(&world.pool)
        .await?;
        Ok(Self { world, policy, id })
    }

    /// Adds a row to the rule: the person, team or schedule it names.
    async fn add(&self, table: &str, names: Value) -> TestResult<Uuid> {
        let mut row = json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": self.policy,
            "onCallDutyPolicyEscalationRuleId": self.id,
        });
        if let (Some(row), Value::Object(names)) = (row.as_object_mut(), names) {
            row.extend(names);
        }
        self.world.create_row(table, row).await
    }

    async fn add_schedule(&self, schedule: Uuid) -> TestResult<Uuid> {
        let names = json!({ "onCallDutyPolicyScheduleId": schedule });
        self.add(SCHEDULES, names).await
    }

    /// Runs the jobs that wait to tell people, as the workers do: whom they emailed what.
    async fn told(&self) -> TestResult<Vec<(String, String)>> {
        let deps = self.world.workers();
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_incidents::register_executors(&mut registry, &deps);
        let job = registry
            .extra_jobs()
            .iter()
            .copied()
            .find(|job| job.name == TELL)
            .ok_or("no such job")?;
        assert!(registry.runs(job));
        let waiting: Vec<Value> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 RETURNING "payload""#,
        )
        .bind(TELL)
        .fetch_all(&self.world.pool)
        .await?;
        let before = self.world.mail.sent().len();
        for payload in waiting {
            let context = WorkerJobContext::new(job.name, job.queue, payload, JobDeadline::none());
            registry.resolve(job).execute(job, &context).await?;
        }
        let mut sent = self.world.mail.sent().split_off(before);
        sent.sort();
        Ok(sent)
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
