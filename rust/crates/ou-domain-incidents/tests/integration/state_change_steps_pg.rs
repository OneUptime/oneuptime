//! What a change of a record sets off besides its first pages (#17757): the clock of a policy that
//! pages again, the records that move with it, its SLA, its owners, its reminders, the video calls
//! that a rule asks for, the entry in its feed and the email to whoever follows its form's request.
//! Here each change is made on a server whose connection to PostgreSQL breaks at one statement of
//! it, at each in turn. Once the change is saved, all is a minute later as it is where nothing
//! broke, and nothing is there twice.

use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use crate::rules_on_change_pg::{
    end_wait_of_jobs, object, run_follow_up_jobs, take_jobs, worker_with_service, Failure, Server,
    AT_ONCE,
};
use crate::state_moves_pg::{fail_next, has_failed};
use async_trait::async_trait;
use futures::future::try_join_all;
use futures::{stream, StreamExt, TryStreamExt};
use ou_db_pg::find_table;
use ou_domain_incidents::domain_jobs::check_sla_breaches;
use ou_domain_incidents::hooks::{FormFollowUpStateChangeNotifier, FormFollowUpStateChangeRelay};
use ou_domain_incidents::on_their_way;
use ou_workers::execution::JobDeadline;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;
use uuid::Uuid;

/// Whoever made a request in a form: the records they were emailed about, once for each email.
#[derive(Debug, Default)]
struct Followers(Mutex<Vec<String>>);

#[async_trait]
impl FormFollowUpStateChangeNotifier for Followers {
    async fn notify_state_change(&self, _: &str, _: &str, record_id: &str, _: &str) {
        self.0.lock().push(record_id.to_string());
    }
}

/// A project where a change of a record sets off all it can.
struct World {
    w: OnCallWorld,
    /// Pages Ada, and again five minutes after an acknowledgement.
    policy: Uuid,
    /// Dan owns the incidents that have it.
    label: Uuid,
    followers: Arc<Followers>,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
        w.page_again_after(policy, 5).await?;
        let label = json!({ "projectId": PROJECT, "name": "Shop", "color": "#dc2626" });
        let label = w.create_row("Label", label).await?;
        let critical = Kind::Incident.severity(Severity::Critical);
        let [sla, any_sla, reminders, bobs, dans, calls] = [(); 6].map(|()| Uuid::new_v4());
        run_sql(
            &w,
            &format!(
                r#"UPDATE "Project" SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = true,
                       "resolveLinkedAlertsWhenIncidentResolved" = true,
                       "resolveIncidentWhenAllLinkedAlertsResolved" = true;
                   INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order",
                       "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes")
                   VALUES ('{sla}', 1, '{PROJECT}', 'Critical', 1, true, 15, 60),
                          ('{any_sla}', 1, '{PROJECT}', 'Any', 2, true, 60, 240);
                   INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId")
                   VALUES ('{sla}', '{critical}');
                   INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order",
                       "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
                   VALUES ('{reminders}', 1, '{PROJECT}', 'Critical', 1, true, 15, 'Acknowledged');
                   INSERT INTO "IncidentReminderRuleIncidentSeverity" ("incidentReminderRuleId", "incidentSeverityId")
                   VALUES ('{reminders}', '{critical}');
                   INSERT INTO "AlertReminderRule" ("version", "projectId", "name", "order",
                       "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
                   VALUES (1, '{PROJECT}', 'All', 1, true, 15, 'Acknowledged');
                   INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners")
                   VALUES ('{bobs}', 1, '{PROJECT}', 'Critical', true, true),
                          ('{dans}', 1, '{PROJECT}', 'Shop', true, true);
                   INSERT INTO "IncidentOwnerRuleIncidentSeverity" ("incidentOwnerRuleId", "incidentSeverityId")
                   VALUES ('{bobs}', '{critical}');
                   INSERT INTO "IncidentOwnerRuleIncidentLabel" ("incidentOwnerRuleId", "labelId")
                   VALUES ('{dans}', '{label}');
                   INSERT INTO "IncidentOwnerRuleOwnerUser" ("incidentOwnerRuleId", "userId")
                   VALUES ('{bobs}', '{BOB}'), ('{dans}', '{DAN}');
                   INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                       "eventType", "workspaceType", "notificationRule")
                   VALUES ('{calls}', 1, '{PROJECT}', 'War room', 'Incident', 'Slack',
                       '{{"shouldStartVideoCall": true}}');
                   {FUNCTIONS}"#
            ),
        )
        .await?;
        Ok(Some(Self {
            w,
            policy,
            label,
            followers: Arc::default(),
        }))
    }

    /// Another server of the installation, with `failure` at one of its statements.
    async fn server(&self, failure: Failure, at: usize) -> TestResult<Server> {
        let relay = FormFollowUpStateChangeRelay::new();
        relay.fill(Arc::clone(&self.followers) as Arc<dyn FormFollowUpStateChangeNotifier>);
        Server::with_followers(&self.w, failure, at, &relay).await
    }

    /// What is to be seen of each of the records.
    async fn seen(&self, records: &[(Kind, Uuid)]) -> TestResult<Vec<Value>> {
        let mut all = Vec::new();
        for (kind, record) in records {
            let mut seen = seen(&self.w, *kind, *record).await?;
            let id = record.to_string();
            let emails = self
                .followers
                .0
                .lock()
                .iter()
                .filter(|of| **of == id)
                .count();
            seen["emailsToFollowers"] = json!(emails);
            all.push(seen);
        }
        Ok(all)
    }
}

/// Two times a second apart at most are one, and a text says neither numbers nor where links lead.
const FUNCTIONS: &str = r#"
    CREATE FUNCTION is_written_once(event text, words text) RETURNS boolean LANGUAGE sql AS
    $$ SELECT event IN ('OwnerRuleExecuted', 'OwnerUserAdded') OR words LIKE '%was updated.**%' $$;
    CREATE FUNCTION is_at(this timestamptz, that timestamptz) RETURNS boolean LANGUAGE sql AS
    $$ SELECT abs(extract(epoch FROM this - that)) < 1 $$;
    CREATE FUNCTION without_numbers(words text) RETURNS text LANGUAGE sql AS
    $$ SELECT regexp_replace(regexp_replace(words, '\]\([^)]*\)', ']', 'g'), '[0-9]+', '#', 'g') $$;
    CREATE TABLE asked_calls (record uuid);
    CREATE FUNCTION note_asked_calls() RETURNS trigger LANGUAGE plpgsql AS
    $$ BEGIN INSERT INTO asked_calls VALUES ((NEW."payload"->'data'->>'recordId')::uuid);
       RETURN NEW; END $$;
    CREATE TRIGGER note_asked_calls AFTER INSERT ON "ou_jobs" FOR EACH ROW
    WHEN (NEW."payload"->>'jobName' = 'RecordVideoCalls') EXECUTE FUNCTION note_asked_calls();"#;

/// What is to be seen of a record, but for what tells it from others of its kind. A time says only
/// whether it is that of the record's last change of state. A cause names Cat as Somebody when it
/// cannot be read whether she is only invited to the project: the change is saved all the same.
///
/// What an edit changed and whom a rule made an owner is written in the feed once, by the edit:
/// such a line may be missing where something failed, and none is there twice.
async fn seen(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Value> {
    let table = kind.table();
    let (timeline, record_column, state_column) = kind.state_timeline();
    let (triggered_by, current) = (kind.triggered_by(), kind.state_column());
    let states = if kind.is_of_alerts() {
        "AlertState"
    } else {
        "IncidentState"
    };
    let event = format!("{}{}FeedEventType", table[..1].to_lowercase(), &table[1..]);
    let is_reminded_of = match kind {
        Kind::Incident | Kind::Alert => r#"record."nextReminderNotificationAt" IS NOT NULL"#,
        Kind::IncidentEpisode | Kind::AlertEpisode => "NULL",
    };
    let slas = if kind == Kind::Incident {
        r#"(SELECT jsonb_agg(jsonb_build_array(rule."name", sla."status",
                       round(extract(epoch FROM sla."responseDeadline" - sla."slaStartedAt") / 60),
                       round(extract(epoch FROM sla."resolutionDeadline" - sla."slaStartedAt") / 60),
                       is_at(sla."respondedAt", moved."since"), is_at(sla."resolvedAt", moved."since"))
                       ORDER BY sla."createdAt")
            FROM "IncidentSla" sla JOIN "IncidentSlaRule" rule ON rule."_id" = sla."incidentSlaRuleId"
            WHERE sla."incidentId" = $1 AND sla."deletedAt" IS NULL)"#
    } else {
        "NULL"
    };
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT jsonb_build_object(
               'state', (SELECT "name" FROM "{states}" WHERE "_id" = record."{current}"),
               'timeline', (SELECT jsonb_agg(jsonb_build_array(state."name", line."endsAt" IS NULL,
                       line."isOwnerNotified", replace(without_numbers(line."rootCause"),
                           'created by Somebody', 'created by [Cat Stevens]'))
                       ORDER BY line."startsAt", line."createdAt")
                   FROM "{timeline}" line JOIN "{states}" state ON state."_id" = line."{state_column}"
                   WHERE line."{record_column}" = $1 AND line."deletedAt" IS NULL),
               'runs', (SELECT jsonb_agg(jsonb_build_array(run."status", run."statusMessage",
                       is_at(run."acknowledgementTimeoutStartedAt", moved."at")) ORDER BY run."createdAt")
                   FROM "OnCallDutyPolicyExecutionLog" run WHERE run."{triggered_by}" = $1),
               'pages', (SELECT jsonb_agg(jsonb_build_array(person."name", page."status",
                       page."statusMessage") ORDER BY page."createdAt")
                   FROM "UserOnCallLog" page JOIN "User" person ON person."_id" = page."userId"
                   WHERE page."{triggered_by}" = $1),
               'owners', (SELECT jsonb_agg(person."name" ORDER BY person."name")
                   FROM "{table}OwnerUser" owner JOIN "User" person ON person."_id" = owner."userId"
                   WHERE owner."{record_column}" = $1 AND owner."deletedAt" IS NULL),
               'feed', (SELECT jsonb_agg(entry ORDER BY entry) FROM (
                   SELECT entry."{event}" || ': ' || without_numbers(entry."feedInfoInMarkdown") AS entry
                   FROM "{table}Feed" entry WHERE entry."{record_column}" = $1
                       AND NOT is_written_once(entry."{event}", entry."feedInfoInMarkdown")) entries),
               'isALineDoubled', (SELECT count(*) > count(DISTINCT entry."{event}")
                   FROM "{table}Feed" entry WHERE entry."{record_column}" = $1
                       AND is_written_once(entry."{event}", entry."feedInfoInMarkdown")),
               'slas', {slas},
               'isRemindedOf', {is_reminded_of},
               -- The job starts none for what is resolved, also when it is asked.
               'areCallsAskedFor', EXISTS (
                   SELECT 1 FROM asked_calls WHERE asked_calls.record = record."_id")
                   OR (SELECT "isResolvedState" FROM "{states}" WHERE "_id" = record."{current}"))
           FROM "{table}" record, (
               SELECT max("createdAt") AS "at", max("startsAt") AS "since" FROM "{timeline}"
               WHERE "{record_column}" = $1 AND "deletedAt" IS NULL) moved
           WHERE record."_id" = $1"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// What changes about a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// Cat moves it to another state. An incident has a linked alert, an episode one record.
    State(Kind, State),
    /// Cat moves an episode of three alerts, or of three incidents with a linked alert each.
    StateOfMany(Kind, State),
    /// An incident gets serious.
    Severity,
    /// An incident gets a label.
    Label,
    /// Somebody wants to be reminded of an incident.
    Reminders,
}

/// The record that changes, then those that follow it.
type Records = [(Kind, Uuid)];

/// Opens a critical incident that names `policies`, with an alert linked to it.
async fn open_with_alert(w: &OnCallWorld, policies: &[Uuid]) -> TestResult<(Uuid, Uuid)> {
    let critical = Severity::Critical;
    let incident = w.open(Kind::Incident, critical, policies).await?;
    let alert = w.open(Kind::Alert, critical, &[]).await?;
    let link = json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert });
    w.create_row("IncidentAlert", link).await?;
    Ok((incident, alert))
}

impl Change {
    /// Opens the record that is to change, with those that follow it.
    async fn open(self, world: &World) -> TestResult<Vec<(Kind, Uuid)>> {
        let (w, policies) = (&world.w, [world.policy]);
        let critical = Severity::Critical;
        match self {
            Self::State(kind @ (Kind::Incident | Kind::Alert), _) => {
                let (incident, alert) = open_with_alert(w, &policies).await?;
                let mut records = vec![(Kind::Incident, incident), (Kind::Alert, alert)];
                records.sort_by_key(|(of, _)| *of != kind);
                Ok(records)
            }
            Self::State(kind, _) => {
                let member = if kind.is_of_alerts() {
                    Kind::Alert
                } else {
                    Kind::Incident
                };
                let record = w.open(member, critical, &[]).await?;
                let episode = w.open_episode_of(member, &[record], &policies).await?;
                Ok(vec![(kind, episode), (member, record)])
            }
            Self::StateOfMany(kind, _) => {
                let (mut members, mut linked) = (Vec::new(), Vec::new());
                for _ in 0..3 {
                    if kind.is_of_alerts() {
                        members.push(w.open(Kind::Alert, critical, &policies).await?);
                    } else {
                        let (incident, alert) = open_with_alert(w, &policies).await?;
                        members.push(incident);
                        linked.push((Kind::Alert, alert));
                    }
                }
                let member = if kind.is_of_alerts() {
                    Kind::Alert
                } else {
                    Kind::Incident
                };
                let episode = w.open_episode_of(member, &members, &[]).await?;
                let members = members.into_iter().map(|record| (member, record));
                Ok([(kind, episode)]
                    .into_iter()
                    .chain(members)
                    .chain(linked)
                    .collect())
            }
            Self::Severity | Self::Label => {
                let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
                Ok(vec![(Kind::Incident, incident)])
            }
            Self::Reminders => {
                let kind = Kind::Incident;
                let incident = json!({ "projectId": PROJECT, "title": "Checkout down",
                    kind.severity_column(): kind.severity(critical), "enableReminders": false });
                Ok(vec![(kind, w.create_row(kind.table(), incident).await?)])
            }
        }
    }

    /// Makes the change through `server`.
    async fn make(self, world: &World, server: &Server, records: &Records) -> TestResult {
        let (kind, record) = *records.first().ok_or("no record")?;
        let changed = match self {
            Self::State(_, state) | Self::StateOfMany(_, state) => {
                let (timeline, record_column, state_column) = kind.state_timeline();
                let line = object(json!({ "projectId": PROJECT, record_column: record,
                    state_column: kind.state(state) }));
                let timeline = find_table(timeline).ok_or("no such table")?;
                let by_cat = signed_in(CAT);
                let created = server.service.create(timeline, line, &by_cat, Vec::new());
                created.await?;
                return Ok(());
            }
            Self::Severity => {
                json!({ kind.severity_column(): kind.severity(Severity::Critical) })
            }
            Self::Label => json!({ "labels": [world.label] }),
            Self::Reminders => json!({ "enableReminders": true }),
        };
        server.update(kind, record, changed).await
    }

    async fn is_saved(self, w: &OnCallWorld, records: &Records) -> TestResult<bool> {
        let (kind, record) = *records.first().ok_or("no record")?;
        let is_so = match self {
            Self::State(_, state) | Self::StateOfMany(_, state) => {
                format!(r#""{}" = '{}'"#, kind.state_column(), kind.state(state))
            }
            Self::Severity => {
                let critical = kind.severity(Severity::Critical);
                format!(r#""{}" = '{critical}'"#, kind.severity_column())
            }
            Self::Label => {
                r#"EXISTS (SELECT 1 FROM "IncidentLabel" WHERE "incidentId" = $1)"#.to_string()
            }
            Self::Reminders => r#""enableReminders""#.to_string(),
        };
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT {is_so} FROM "{}" WHERE "_id" = $1"#,
            kind.table()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?)
    }
}

/// Which of the statements in `at` fail while `change` is made: each, or for one of many records a
/// dozen of them.
fn some_of(at: RangeInclusive<usize>, change: Change) -> impl Iterator<Item = usize> {
    let apart = match change {
        Change::StateOfMany(..) => at.clone().count().div_ceil(12),
        _ => 1,
    };
    at.step_by(apart.max(1))
}

/// How many jobs are not done, but for those that start the calls, which nobody waits for.
async fn jobs_left(w: &OnCallWorld) -> TestResult<i64> {
    let sql = r#"SELECT count(*) FROM "ou_jobs" WHERE "status" IN ('queued', 'running')
                 AND "payload"->>'jobName' <> 'RecordVideoCalls'"#;
    Ok(sqlx::query_scalar(sql).fetch_one(&w.pool).await?)
}

/// Makes `change` once for each statement of it that is to end in `failure`, and sees what became of
/// it a minute later.
async fn is_done_once(change: Change, failure: Failure) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.w;

    let sound = world.server(Failure::Lost, usize::MAX).await?;
    let (untouched, changed) = (change.open(&world).await?, change.open(&world).await?);
    w.settle().await;
    run_sql(w, r#"DELETE FROM "ou_jobs""#).await?;
    change.make(&world, &sound, &changed).await?;
    w.settle().await;
    assert_eq!(jobs_left(w).await?, 0, "nothing is left to do");
    let statements = sound.statements();
    let (before, after) = (world.seen(&untouched).await?, world.seen(&changed).await?);
    assert_ne!(before, after);

    let cases = some_of(sound.statements_that_fail(failure), change);
    let opened: Vec<_> = stream::iter(cases)
        .map(|at| {
            let world = &world;
            async move { TestResult::Ok((change.open(world).await?, at)) }
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;
    w.settle().await;
    // What the creates left to do is none of this test's.
    run_sql(w, r#"DELETE FROM "ou_jobs""#).await?;

    let made: Vec<_> = stream::iter(opened)
        .map(|(records, at)| {
            let world = &world;
            async move {
                let server = world.server(failure, at).await?;
                let answer = change.make(world, &server, &records).await;
                on_their_way::finish().await;
                server.pool.close().await;
                let is_saved = change.is_saved(&world.w, &records).await?;
                let what = format!("{failure:?} at {at} of {statements}, answered {answer:?}");
                assert!(is_saved || answer.is_err(), "{what}");
                TestResult::Ok((records, is_saved, what))
            }
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;

    // A clock that starts only with a job would show.
    sleep(Duration::from_secs(2)).await;
    let worker = worker_with_service(w, &sound.service).await?;
    end_wait_of_jobs(w).await?;
    let ended = try_join_all((0..AT_ONCE).map(|_| take_jobs(&worker))).await?;
    let ended = ended.concat();
    assert!(!ended.is_empty(), "{made:#?}");
    assert!(ended.iter().all(|ended| *ended), "{ended:?}");
    w.settle().await;
    assert_eq!(jobs_left(w).await?, 0);

    let mut wrong = Vec::new();
    for (records, is_saved, what) in &made {
        let seen = world.seen(records).await?;
        let expected = if *is_saved { &after } else { &before };
        if seen != *expected {
            wrong.push(format!("{what}: saved {is_saved}, {seen:#?}"));
        }
    }
    let count = wrong.len();
    wrong.truncate(4);
    assert!(
        wrong.is_empty(),
        "{count} of {} are not as they should be, {after:#?}:\n{}",
        made.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// Each failure in a test of its own: a change has many statements.
macro_rules! whatever_fails {
    ($($name:ident: $change:expr;)+) => {$(
        mod $name {
            use super::*;

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_a_statement_is_lost() -> TestResult {
                is_done_once($change, Failure::Lost).await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_an_answer_is_lost() -> TestResult {
                is_done_once($change, Failure::Unanswered).await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_the_server_stops() -> TestResult {
                is_done_once($change, Failure::Stopped).await
            }
        }
    )+};
}

whatever_fails! {
    an_acknowledged_incident_is_followed: Change::State(Kind::Incident, State::Acknowledged);
    a_resolved_incident_is_followed: Change::State(Kind::Incident, State::Resolved);
    an_incident_follows_the_last_of_its_alerts: Change::State(Kind::Alert, State::Resolved);
    an_acknowledged_episode_is_followed: Change::State(Kind::AlertEpisode, State::Acknowledged);
    a_resolved_episode_is_followed: Change::State(Kind::IncidentEpisode, State::Resolved);
    an_acknowledged_episode_is_followed_by_all_its_alerts:
        Change::StateOfMany(Kind::AlertEpisode, State::Acknowledged);
    a_resolved_episode_is_followed_by_incidents_and_linked_alerts:
        Change::StateOfMany(Kind::IncidentEpisode, State::Resolved);
    a_new_severity_is_followed: Change::Severity;
    a_new_label_is_followed: Change::Label;
    reminders_somebody_wants_are_sent: Change::Reminders;
}

/// Cat acknowledges a record of each kind when no clock can be started. Four minutes later somebody
/// moves it on to `next`, if at all, and then its job runs. Answers whom each was notified about
/// once the policy's five minutes are over, counted from the acknowledgement.
async fn paged_after_a_lost_clock(next: Option<State>) -> TestResult<Vec<Vec<String>>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(Vec::new());
    };
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.page_again_after(policy, 5).await?;
    let worker = worker_with_service(&w, &w.service).await?;
    let mut paged = Vec::new();
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        run_sql(&w, r#"DELETE FROM "ou_jobs""#).await?;
        let clock = r#"NEW."acknowledgementTimeoutStartedAt" IS NOT NULL"#;
        fail_next(&w.pool, "OnCallDutyPolicyExecutionLog", "UPDATE", clock).await?;
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        assert!(has_failed(&w.pool).await?, "{kind:?}");

        let (timeline, record_column, _) = kind.state_timeline();
        run_sql(
            &w,
            &format!(
                r#"UPDATE "{timeline}" SET "createdAt" = "createdAt" - interval '4 minutes',
                       "startsAt" = "startsAt" - interval '4 minutes',
                       "endsAt" = "endsAt" - interval '4 minutes'
                   WHERE "{record_column}" = '{record}'"#
            ),
        )
        .await?;
        if let Some(next) = next {
            w.move_to(kind, record, next, &signed_in(DAN)).await?;
        }
        assert_eq!(run_follow_up_jobs(&w, &worker).await?, [true], "{kind:?}");
        w.page_again_job(0).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");
        // Twice within the minute, and nobody is paged twice.
        for _ in 0..2 {
            w.page_again_job(2).await?;
            w.settle().await;
        }
        paged.push(w.people_notified(kind, record).await?);
    }
    Ok(paged)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clock_that_starts_late_counts_from_the_acknowledgement() -> TestResult {
    for paged in paged_after_a_lost_clock(None).await? {
        assert_eq!(paged, ["Ada", "Cat", "Ada"]);
    }
    Ok(())
}

/// "Investigating" is a state the project added after "Acknowledged".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clock_starts_late_for_what_somebody_investigates_meanwhile() -> TestResult {
    for paged in paged_after_a_lost_clock(Some(State::Investigating)).await? {
        assert_eq!(paged, ["Ada", "Cat", "Ada"]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_paged_again_about_what_is_resolved_meanwhile() -> TestResult {
    for paged in paged_after_a_lost_clock(Some(State::Resolved)).await? {
        assert_eq!(paged, ["Ada"]);
    }
    Ok(())
}

/// The job that looks for missed deadlines comes before the one that writes down the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_that_is_not_written_down_yet_is_no_missed_deadline() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.w;
    let kind = Kind::Incident;
    let incident = w.open(kind, Severity::Critical, &[]).await?;
    w.settle().await;
    let answer = r#"NEW."respondedAt" IS NOT NULL"#;
    fail_next(&w.pool, "IncidentSla", "UPDATE", answer).await?;
    w.move_to(kind, incident, State::Acknowledged, &signed_in(CAT))
        .await?;
    assert!(has_failed(&w.pool).await?);
    // It was given in time, and the time is over now.
    run_sql(
        w,
        r#"UPDATE "IncidentSla" SET "responseDeadline" = clock_timestamp(),
               "slaStartedAt" = now() - interval '15 minutes'"#,
    )
    .await?;
    sleep(Duration::from_millis(20)).await;
    check_sla_breaches(&w.workers(), &JobDeadline::none()).await?;
    let (status, is_in_time): (String, bool) =
        sqlx::query_as(r#"SELECT "status", "respondedAt" < "responseDeadline" FROM "IncidentSla""#)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!((status.as_str(), is_in_time), ("On Track", true));
    Ok(())
}
