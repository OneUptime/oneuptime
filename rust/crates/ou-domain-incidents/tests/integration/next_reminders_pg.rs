//! What a change of a reminder rule does to the next reminders of the open records: a job works
//! them out, whatever becomes of the server that wrote the change, and one that cannot alter when a
//! reminder goes out leaves them when they are.

use super::incidents_rules_maintenance_pg::{
    build_executor_deps, build_service, id_of, obj, reminder_rule_changes, seed_project, table,
    work_out_next_reminders, SeededProject, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{DbError, DeleteBy, InteractionProps, UpdateBy};
use ou_domain_incidents::rules::{refresh_open_records_for_reminder_rule, ReminderRecordKind};
use ou_testkit::TestPgDatabase;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The kinds of records that have reminder rules.
const KINDS: [&str; 3] = ["Incident", "Alert", "ScheduledMaintenance"];

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    deps: ExecutorDeps,
    project: SeededProject,
    /// Every record has the first of them.
    labels: [Uuid; 2],
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = seed_project(&pool).await?;
        let mut labels = [Uuid::nil(); 2];
        for (label, name) in labels.iter_mut().zip(["payments", "checkout"]) {
            *label = sqlx::query_scalar(
                r#"INSERT INTO "Label" ("version", "projectId", "name", "slug", "color")
                   VALUES (1, $1, $2, $2, '#000000') RETURNING "_id""#,
            )
            .bind(project.project_id)
            .bind(name)
            .fetch_one(&pool)
            .await?;
        }
        let deps = build_executor_deps(&pool, build_service(&pool)?);
        Ok(Some(Self {
            _db: db,
            pool,
            deps,
            project,
            labels,
        }))
    }

    /// The severity records of `kind` have here, and another one; none for maintenance events.
    fn severities(&self, kind: &str) -> Option<(&'static str, [Uuid; 2])> {
        let p = &self.project;
        match kind {
            "Incident" => Some(("incidentSeverities", [p.sev_high, p.sev_low])),
            "Alert" => Some(("alertSeverities", [p.alert_sev_high, p.alert_sev_low])),
            _ => None,
        }
    }

    async fn create(&self, table_name: &str, mut data: Map<String, Value>) -> TestResult<Uuid> {
        data.insert("projectId".to_string(), json!(self.project.project_id));
        let root = InteractionProps::root();
        let created = self
            .deps
            .service
            .create(table(table_name)?, data, &root, Vec::new())
            .await?;
        id_of(&created.record)
    }

    /// An open record of `kind`.
    async fn open(&self, kind: &str, title: &str) -> TestResult<Uuid> {
        let mut record = obj(json!({ "title": title, "labels": [self.labels[0]] }));
        match self.severities(kind) {
            Some((_, [severity, _])) => {
                let column = format!("{}SeverityId", kind.to_lowercase());
                record.insert(column, json!(severity));
            }
            None => record.extend(obj(json!({
                "startsAt": "2030-01-01T00:00:00Z",
                "endsAt": "2030-01-01T02:00:00Z",
            }))),
        }
        self.create(kind, record).await
    }

    async fn save(&self, kind: &str, rule: Uuid, data: Map<String, Value>) -> TestResult {
        let update_by = UpdateBy::by_id(rule, data, InteractionProps::root());
        let rules = table(&format!("{kind}ReminderRule"))?;
        self.deps.service.update_by(rules, update_by).await?;
        Ok(())
    }

    /// When each record of `kind` is next reminded of, in the order of their titles.
    async fn next(&self, kind: &str) -> TestResult<Vec<Option<DateTime<Utc>>>> {
        let sql = format!(r#"SELECT "nextReminderNotificationAt" FROM "{kind}" ORDER BY "title""#);
        let next = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
        Ok(next.fetch_all(&self.pool).await?)
    }
}

/// The Dashboard sends the whole rule with each save, so a rule is held against what it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_what_can_alter_when_a_reminder_goes_out_works_the_next_ones_out_again() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let [payments, checkout] = world.labels;
    for kind in KINDS {
        world.open(kind, "Payments fail").await?;
        let rules = format!("{kind}ReminderRule");
        let mut rule = obj(json!({
            "name": "Hourly",
            "description": "By day",
            "isEnabled": true,
            "reminderIntervalInMinutes": 60,
            "stopRemindersOnState": "Resolved",
            "labels": [payments],
        }));
        let mut words = json!({ "name": "Every hour", "description": "By night" });
        let mut altering = vec![
            json!({ "reminderIntervalInMinutes": 30 }),
            json!({ "labels": [payments, checkout] }),
            json!({ "labels": [checkout] }),
        ];
        match world.severities(kind) {
            Some((list, [high, low])) => {
                rule.insert(list.to_string(), json!([high]));
                altering.push(json!({ list: [low] }));
                altering.push(json!({ "stopRemindersOnState": "Acknowledged" }));
            }
            None => {
                altering.push(json!({ "remindWhileScheduled": true }));
                altering.push(json!({ "stopRemindersOnState": "Ongoing" }));
            }
        }
        if kind == "Incident" {
            words["reminderMessage"] = json!("Is it still open?");
            words["reminderTarget"] = json!("OwnersOnly");
        }
        altering.push(json!({ "isEnabled": false }));

        let id = world.create(&rules, rule.clone()).await?;
        assert_eq!(work_out_next_reminders(&world.deps).await?, 1, "{kind}");
        let hourly = world.next(kind).await?;
        assert!(hourly[0].is_some(), "{kind}");
        for change in [json!({}), words] {
            rule.extend(obj(change.clone()));
            world.save(kind, id, rule.clone()).await?;
            let waiting = reminder_rule_changes(&world.pool).await?;
            assert!(waiting.is_empty(), "{kind}, {change}: {waiting:?}");
            assert_eq!(world.next(kind).await?, hourly, "{kind}, {change}");
        }
        for change in altering {
            rule.extend(obj(change.clone()));
            world.save(kind, id, rule.clone()).await?;
            let worked_out = work_out_next_reminders(&world.deps).await?;
            assert_eq!(worked_out, 1, "{kind}, {change}");
        }

        // A rule that is off reminds nobody, whatever becomes of it.
        rule.insert("reminderIntervalInMinutes".to_string(), json!(15));
        world.save(kind, id, rule.clone()).await?;
        let delete_by = DeleteBy::by_id(id, InteractionProps::root());
        let service = &world.deps.service;
        service.delete_by(table(&rules)?, delete_by).await?;
        world.create(&rules, rule).await?;
        let waiting = reminder_rule_changes(&world.pool).await?;
        assert!(waiting.is_empty(), "{kind}: {waiting:?}");
    }
    Ok(())
}

/// The conditions of a rule say whether it is on: the form sends `isEnabled: false` beside them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_with_conditions_is_held_against_them_too() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let form = |name: &str, matches: &str, is_on: bool| {
        obj(json!({
            "name": name,
            "reminderIntervalInMinutes": 60,
            "isEnabled": false,
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": matches,
                "filters": [],
                "isEnabled": is_on,
            },
        }))
    };
    for kind in KINDS {
        let rules = format!("{kind}ReminderRule");
        let id = world.create(&rules, form("Hourly", "All", true)).await?;
        assert_eq!(work_out_next_reminders(&world.deps).await?, 1, "{kind}");
        for (saved, worked_out) in [
            (form("Every hour", "All", true), 0),
            (form("Every hour", "Any", true), 1),
            (form("Every hour", "Any", false), 1),
            (form("Hourly", "All", false), 0),
            (form("Hourly", "All", true), 1),
        ] {
            world.save(kind, id, saved.clone()).await?;
            let runs = work_out_next_reminders(&world.deps).await?;
            assert_eq!(runs, worked_out, "{kind}: {saved:?}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_several_changes_one_job_waits_which_counts_from_the_last() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.open("Incident", "Payments fail").await?;
    let every =
        |minutes: i64| obj(json!({ "name": "Often", "reminderIntervalInMinutes": minutes }));
    let rule = world.create("IncidentReminderRule", every(60)).await?;
    let first = reminder_rule_changes(&world.pool).await?;
    world.save("Incident", rule, every(30)).await?;
    let waiting = reminder_rule_changes(&world.pool).await?;
    let changed_at = |changes: &[(i64, Value)]| -> TestResult<DateTime<Utc>> {
        let [(_, told)] = changes else {
            return Err(format!("not one job: {changes:?}").into());
        };
        Ok(serde_json::from_value(told["data"]["changedAt"].clone())?)
    };
    let last = changed_at(&waiting)?;
    assert!(last > changed_at(&first)?);
    // Whoever saved the rule waited for nothing.
    assert!(world.next("Incident").await?[0].is_none());

    assert_eq!(work_out_next_reminders(&world.deps).await?, 1);
    let next = world.next("Incident").await?[0].ok_or("no reminder")?;
    let late = next - (last + Duration::minutes(30));
    assert_eq!(late.num_milliseconds(), 0);

    // The run comes long after the change: what was due in between can have gone out.
    world.save("Incident", rule, every(10)).await?;
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "payload" = jsonb_set("payload", '{data,changedAt}', to_jsonb(NOW() - INTERVAL '1 hour'))
           WHERE "payload" ->> 'jobName' = 'ReminderRule:WorkOutNextReminders'"#,
    )
    .execute(&world.pool)
    .await?;
    let runs_at = Utc::now();
    assert_eq!(work_out_next_reminders(&world.deps).await?, 1);
    let next = world.next("Incident").await?[0].ok_or("no reminder")?;
    assert!(next >= runs_at + Duration::minutes(10), "{next}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_fails_is_done_by_the_next_try_and_the_others_stay() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    for title in ["Payments fail", "Search is slow"] {
        world.open("Incident", title).await?;
    }
    sqlx::raw_sql(
        r#"CREATE FUNCTION not_now() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'not now'; END $$;
           CREATE TRIGGER not_now BEFORE UPDATE ON "Incident" FOR EACH ROW
           WHEN (NEW."title" = 'Search is slow') EXECUTE FUNCTION not_now()"#,
    )
    .execute(&world.pool)
    .await?;
    let hourly = obj(json!({ "name": "Hourly", "reminderIntervalInMinutes": 60 }));
    world.create("IncidentReminderRule", hourly).await?;

    let failed = work_out_next_reminders(&world.deps).await.err();
    let failed = failed.ok_or("it is done without the one that fails")?;
    assert!(
        failed.to_string().contains("1 of 2 open records"),
        "{failed}"
    );
    let next = world.next("Incident").await?;
    assert!(next[0].is_some() && next[1].is_none(), "{next:?}");

    sqlx::raw_sql(r#"DROP TRIGGER not_now ON "Incident""#)
        .execute(&world.pool)
        .await?;
    assert_eq!(work_out_next_reminders(&world.deps).await?, 1);
    let done = [next[0], next[0]];
    assert_eq!(world.next("Incident").await?, done);

    // A run that comes to its time limit says that it is not done, and writes no more.
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("it took too long".to_string()));
    let (kind, project) = (ReminderRecordKind::Incident, world.project.project_id);
    let later = Utc::now() + Duration::hours(1);
    let cut = refresh_open_records_for_reminder_rule(&world.pool, kind, project, later, &over);
    assert!(cut.await.is_err());
    assert_eq!(world.next("Incident").await?, done);
    Ok(())
}

/// So a server that stops leaves no rule changed whose records nobody works out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_is_changed_together_with_its_job_or_not_at_all() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = InteractionProps::root();
    let service = &world.deps.service;
    for kind in KINDS {
        let rules = format!("{kind}ReminderRule");
        let every = |minutes: i64, order: i64| {
            obj(json!({
                "name": format!("Every {minutes} minutes"),
                "order": order,
                "reminderIntervalInMinutes": minutes,
            }))
        };
        let first = world.create(&rules, every(60, 1)).await?;
        let second = world.create(&rules, every(30, 2)).await?;
        let stand = async || -> TestResult<Vec<(String, i32)>> {
            let sql = format!(r#"SELECT "name", "order" FROM "{rules}" ORDER BY "order""#);
            let rules = sqlx::query_as(sqlx::AssertSqlSafe(sql));
            Ok(rules.fetch_all(&world.pool).await?)
        };
        let before = stand().await?;
        assert_eq!(before.len(), 2, "{kind}");

        sqlx::raw_sql(
            r#"CREATE OR REPLACE FUNCTION no_job() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'no job'; END $$;
               CREATE TRIGGER no_job BEFORE INSERT ON "ou_jobs" FOR EACH ROW
               WHEN (NEW."payload" ->> 'jobName' = 'ReminderRule:WorkOutNextReminders')
               EXECUTE FUNCTION no_job()"#,
        )
        .execute(&world.pool)
        .await?;
        let (rules, second_goes) = (table(&rules)?, DeleteBy::by_id(second, root.clone()));
        let refused: [Option<DbError>; 2] = [
            service.delete_by(rules, second_goes).await.err(),
            service
                .move_in_list(rules, second, first, &root)
                .await
                .err(),
        ];
        assert!(refused.iter().all(Option::is_some), "{kind}: {refused:?}");
        assert!(world.save(kind, first, every(5, 1)).await.is_err());
        assert!(world.create(rules.table_name, every(5, 3)).await.is_err());
        assert_eq!(stand().await?, before, "{kind}");
        sqlx::raw_sql(r#"DROP TRIGGER no_job ON "ou_jobs""#)
            .execute(&world.pool)
            .await?;
    }
    Ok(())
}
