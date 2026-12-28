//! The first level of an on-call policy is paged as soon as its run is written (#16914), or as
//! soon as nothing holds the run any more (#17296): in every test here the job that pages
//! overdue runs once a minute does not run, unless the test runs it.

use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_ai::release_first_responder_holds_in_pg_with_feed;
use ou_config::EnvSource;
use ou_db_pg::on_call_run_feed::OnCallRunFeedNews;
use ou_domain_incidents::escalation::{
    EscalationEngine, StartExecutionRequest, TriggeredRecordKind,
};
use ou_domain_incidents::schedule_math::{
    DailyRestriction, RestrictionTimes, RestrictionType, WallClockTime,
};
use ou_domain_incidents::state::{
    DomainClock, NotificationDispatcher, OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage,
};
use ou_monitor::record_text::MonitorIdentity;
use ou_monitor::records::{
    DependencySuppression, MonitorRecordResources, MonitorRecords, Opening, RecordKind,
};
use serde_json::json;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// A record whose policies page: the first notification is written within a few seconds of the
/// record, to whom the first level names, and the second level waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_page_about_a_new_record_goes_out_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, CAT], 5), (&[BOB], 5)])
        .await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 2).await?, ["Ada", "Cat"]);
        let created: chrono::DateTime<Utc> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "createdAt" FROM "{}" WHERE "_id" = $1"#,
            kind.table()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?;
        for sent in w.notified(kind, record).await? {
            assert!(
                sent.at - created < Duration::seconds(10),
                "{kind:?}: {sent:?}, and the record is of {created}"
            );
        }

        // The job that runs every minute finds nothing left to do, whenever it comes.
        w.run_job(0).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?.len(), 2, "{kind:?}");
        let runs = w.runs(kind, record).await?;
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].status, "Executing", "{runs:?}");

        // And the ladder goes on from the first page.
        w.run_job(6).await?;
        assert_eq!(
            w.wait_for_people(kind, record, 3).await?,
            ["Ada", "Cat", "Bob"]
        );
    }
    Ok(())
}

/// The job that moves runs on comes every minute, a few milliseconds early or late: the level it
/// pages is followed by the next at the job a minute later, not at the one after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_that_waits_a_minute_is_followed_by_the_next_a_minute_later() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy(
            "Payments",
            &[(&[ADA], 1), (&[BOB], 1), (&[CAT], 1), (&[DAN], 1)],
        )
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        let first_minute = Utc::now() + Duration::seconds(62);
        for (minutes, early_or_late_millis, people) in [(0, 500, 2), (1, 100, 3), (2, -300, 4)] {
            let job = first_minute
                + Duration::seconds(60 * minutes)
                + Duration::milliseconds(early_or_late_millis);
            w.run_job_at(job - Duration::seconds(10)).await?;
            w.settle().await;
            let before = w.people_notified(kind, record).await?;
            assert_eq!(
                before.len(),
                people - 1,
                "{kind:?}: {before:?} ten seconds early"
            );
            w.run_job_at(job).await?;
            w.wait_for_people(kind, record, people).await?;
        }
    }
    Ok(())
}

/// A mail service that does not answer holds up the page it was asked to send, and neither the
/// record's creation nor the page of the record's other policy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_provider_does_not_delay_the_record_or_another_policy() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let database = w.policy("Database", &[(&[BOB], 5)]).await?;
    let slow = w.mail.mail_service.clone().write_owned().await;

    let incident = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        w.open(Kind::Incident, Severity::Critical, &[payments, database]),
    )
    .await
    .map_err(|_| "the record waited for the mail service")??;
    // Both are being paged while the mail service answers nobody.
    let asked = tokio::time::Instant::now();
    loop {
        let sending: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT "alertSentToUserId") FROM "OnCallDutyPolicyExecutionLogTimeline" line
               JOIN "OnCallDutyPolicyExecutionLog" run ON run."_id" = line."onCallDutyPolicyExecutionLogId"
               WHERE run."triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_one(&w.pool)
        .await?;
        if sending == 2 {
            break;
        }
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(20),
            "one policy waits for the other: {:?}",
            w.runs(Kind::Incident, incident).await?
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(w.mail.people().is_empty());

    drop(slow);
    let mut people = w.wait_for_people(Kind::Incident, incident, 2).await?;
    people.sort();
    assert_eq!(people, ["Ada", "Bob"]);
    Ok(())
}

/// The run is started by whoever wrote it and by the job that comes at the same moment: one of
/// them pages, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_and_the_job_at_the_same_moment_page_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA, BOB, CAT], 5)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        for _ in 0..5 {
            let record = w.open(kind, Severity::Critical, &[policy]).await?;
            let runs: Vec<Uuid> = w.runs(kind, record).await?.iter().map(|r| r.id).collect();
            let (first, second, _) =
                tokio::join!(w.run_job(0), w.run_job(0), w.starter.start(&runs));
            first?;
            second?;
            w.wait_for_people(kind, record, 3).await?;
            w.settle().await;
            assert_eq!(
                w.people_notified(kind, record).await?,
                ["Ada", "Bob", "Cat"],
                "{:?}",
                w.runs(kind, record).await?
            );
        }
    }
    Ok(())
}

/// A clock that is a millisecond later each time it is read.
#[derive(Debug)]
struct LaterEachTime(AtomicI64);

impl DomainClock for LaterEachTime {
    fn now(&self) -> DateTime<Utc> {
        let millis = self.0.fetch_add(1, Ordering::Relaxed);
        DateTime::from_timestamp_millis(millis).unwrap_or_default()
    }
}

/// A record's feed says once that a policy started paging, however long the run took to write:
/// whoever starts the run looks for that entry from the moment the run was written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_is_told_once_in_the_feed() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let a_moment_ago = Utc::now() - Duration::seconds(5);
    let engine = EscalationEngine::new(
        Arc::clone(&w.store),
        Arc::clone(&w.live) as Arc<dyn NotificationDispatcher>,
        Arc::new(LaterEachTime(AtomicI64::new(
            a_moment_ago.timestamp_millis(),
        ))),
    );
    for (kind, record_kind) in [
        (Kind::Incident, TriggeredRecordKind::Incident),
        (Kind::Alert, TriggeredRecordKind::Alert),
    ] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let run = engine
            .schedule_execution(StartExecutionRequest {
                project_id: PROJECT.to_string(),
                on_call_duty_policy_id: policy.to_string(),
                record_kind,
                record_id: record.to_string(),
                trigger_title: "Checkout down".to_string(),
                is_test_page: false,
            })
            .await?;
        w.run_feed
            .tell_run(Uuid::parse_str(&run.id)?, OnCallRunFeedNews::Created)
            .await;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        let entries = w.feed(kind, record).await?;
        let starts = entries
            .iter()
            .filter(|entry| entry.ends_with("started paging."));
        assert_eq!(starts.count(), 1, "{kind:?}: {entries:?}");
    }
    Ok(())
}

/// When the record's feed says that a policy started paging.
async fn starts_in_feed(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Vec<DateTime<Utc>>> {
    let table = kind.table();
    let column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "postedAt" FROM "{table}Feed"
           WHERE "{column}" = $1 AND "feedInfoInMarkdown" LIKE '%started paging%'"#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// Whoever creates a run, or lets a held one go, and the job that starts it may tell of its start
/// at the same moment: the feed says it once, at the moment it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_that_several_tell_of_is_once_in_the_feed() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let everybody_tells = async |run: Uuid, news: OnCallRunFeedNews| {
        let tell = || w.run_feed.tell_run(run, news);
        tokio::join!(tell(), tell(), tell(), tell());
    };
    for (kind, record_kind) in [
        (Kind::Incident, TriggeredRecordKind::Incident),
        (Kind::Alert, TriggeredRecordKind::Alert),
    ] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let run = w
            .engine()
            .schedule_execution(StartExecutionRequest {
                project_id: PROJECT.to_string(),
                on_call_duty_policy_id: policy.to_string(),
                record_kind,
                record_id: record.to_string(),
                trigger_title: "Checkout down".to_string(),
                is_test_page: false,
            })
            .await?;
        everybody_tells(Uuid::parse_str(&run.id)?, OnCallRunFeedNews::Created).await;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        assert_eq!(starts_in_feed(&w, kind, record).await?.len(), 1, "{kind:?}");
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"]);

        let held = w.open(kind, Severity::Low, &[]).await?;
        let let_go_at = hold_and_let_go(&w, kind, held, policy).await?;
        let run = w.runs(kind, held).await?[0].id;
        everybody_tells(run, OnCallRunFeedNews::StartedFromWaiting).await;
        assert_eq!(w.wait_for_people(kind, held, 1).await?, ["Ada"]);
        w.settle().await;
        let starts = starts_in_feed(&w, kind, held).await?;
        assert_eq!(starts.len(), 1, "{kind:?}: {starts:?}");
        assert_eq!(starts[0].timestamp_millis(), let_go_at.timestamp_millis());
        assert_eq!(w.people_notified(kind, held).await?, ["Ada"]);
    }
    Ok(())
}

/// A page that waited is in the feed when it went out, not when its record was opened, and its
/// run keeps that moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_after_a_wait_is_in_the_feed_when_it_was() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let started = async |kind: Kind, record: Uuid| -> TestResult<DateTime<Utc>> {
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        let starts = starts_in_feed(&w, kind, record).await?;
        assert_eq!(starts.len(), 1, "{kind:?}: {starts:?}");
        let kept: Option<DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "pagingStartsAt" FROM "OnCallDutyPolicyExecutionLog" WHERE "{}" = $1"#,
            kind.triggered_by()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?;
        // The feed keeps milliseconds.
        assert_eq!(
            kept.map(|kept| kept.timestamp_millis()),
            Some(starts[0].timestamp_millis()),
            "{kind:?}"
        );
        Ok(starts[0])
    };
    for kind in [Kind::Incident, Kind::Alert] {
        let waited = w.open(kind, Severity::Low, &[]).await?;
        w.hold(kind, waited, policy).await?;
        let its_moment_came = Utc::now() + Duration::minutes(11);
        w.run_job_until(its_moment_came, &|| false).await?;
        let at = started(kind, waited).await?;
        assert!(at >= its_moment_came - Duration::seconds(1), "{at}");

        // The job finds a page that was let go before anybody told the feed of it.
        let let_go = w.open(kind, Severity::Low, &[]).await?;
        let let_go_at = hold_and_let_go(&w, kind, let_go, policy).await?;
        w.run_job(0).await?;
        let at = started(kind, let_go).await?;
        assert_eq!(at.timestamp_millis(), let_go_at.timestamp_millis());
    }
    Ok(())
}

/// Two policies of one record name Bob: he is paged once, by one of them, and the other's log
/// says who paged him.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policies_that_start_together_page_the_same_person_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[BOB, ADA], 5)]).await?;
    let database = w.policy("Database", &[(&[BOB, CAT], 5)]).await?;
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[payments, database])
        .await?;
    w.wait_for_people(Kind::Incident, incident, 3).await?;
    w.settle().await;
    let mut people = w.people_notified(Kind::Incident, incident).await?;
    people.sort();
    assert_eq!(people, ["Ada", "Bob", "Cat"]);
    Ok(())
}

/// A policy somebody adds to an open record (Execute On-Call Policy) pages at once, and the one
/// that is there already does not page again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_added_to_an_open_record_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[payments]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.start_policy(kind, record, database, &signed_in(DAN))
            .await?;
        assert_eq!(w.wait_for_people(kind, record, 2).await?, ["Ada", "Bob"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?.len(), 2, "{kind:?}");
    }
    Ok(())
}

/// An on-call rule that comes to match an incident whose severity was raised pages at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_that_comes_to_match_an_incident_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.on_call_rule(
        Kind::Incident,
        "Critical incidents",
        "Right Away",
        Severity::Critical,
        &[policy],
    )
    .await?;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    assert!(w.runs(Kind::Incident, incident).await?.is_empty());

    raise(&w, Kind::Incident, incident).await?;
    assert_eq!(
        w.wait_for_people(Kind::Incident, incident, 1).await?,
        ["Ada"]
    );
    Ok(())
}

/// An on-call rule that asks who owns an alert pages at once, when somebody becomes its owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_that_comes_to_match_an_alert_s_owner_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let rule = w
        .on_call_rule(
            Kind::Alert,
            "What Bob owns",
            "Right Away",
            Severity::Critical,
            &[policy],
        )
        .await?;
    let owned_by_bob = json!({ "schemaVersion": 1, "filterCondition": "All",
        "filters": [{ "field": "alertOwners", "operator": "HasAnyOf", "value": [BOB] }] });
    w.change("AlertOnCallRule", rule, json!({ "criteria": owned_by_bob }))
        .await?;
    let alert = w.open(Kind::Alert, Severity::Critical, &[]).await?;
    assert!(w.runs(Kind::Alert, alert).await?.is_empty());

    let owner = json!({ "projectId": PROJECT, "alertId": alert, "userId": BOB });
    w.create_row("AlertOwnerUser", owner).await?;
    assert_eq!(w.wait_for_people(Kind::Alert, alert, 1).await?, ["Ada"]);
    Ok(())
}

/// The incidents and alerts a monitor opens page at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_a_monitor_opens_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let monitor = w.monitor().await?;
    let records = MonitorRecords::new(w.pool.clone(), Arc::clone(&w.service), &EnvSource::new())
        .with_run_feed(w.run_feed.clone());
    let identity = MonitorIdentity {
        id: monitor.to_string(),
        name: Some("Checkout API".to_string()),
        description: None,
        slug: Some("checkout-api".to_string()),
        monitor_type: "Website".to_string(),
    };
    let template = |severity_column: &str, severity: Uuid| {
        json!([{
            "id": "tpl-1",
            "title": "Checkout down",
            "description": "5xx spike",
            severity_column: severity,
            "onCallPolicyIds": [policy],
        }])
    };
    let criteria = json!({
        "createIncidents": true,
        "createAlerts": true,
        "incidents": template("incidentSeverityId", Kind::Incident.severity(Severity::Critical)),
        "alerts": template("alertSeverityId", Kind::Alert.severity(Severity::Critical)),
    });
    for (kind, opens) in [
        (Kind::Incident, RecordKind::Incident),
        (Kind::Alert, RecordKind::Alert),
    ] {
        let opened = records
            .open_for_criteria(
                opens,
                Opening {
                    monitor: &identity,
                    monitor_id: monitor,
                    project_id: PROJECT,
                    criteria: criteria.as_object().ok_or("criteria are an object")?,
                    root_cause: "Monitor offline",
                    check: &json!({}),
                    resources: &MonitorRecordResources::for_evaluation(None),
                },
                &[],
                &DependencySuppression::default(),
            )
            .await;
        assert_eq!(opened.len(), 1, "{kind:?}");
        assert_eq!(w.wait_for_people(kind, opened[0], 1).await?, ["Ada"]);
        w.settle().await;
        assert_eq!(w.runs(kind, opened[0]).await?.len(), 1);
    }
    Ok(())
}

// ============================================================================
// Pages that start before their time (#17296)
// ============================================================================

/// Page now, on an incident and on an alert: every policy OneUptime AI holds pages at once, and
/// each says so once in the record's feed. Pressed twice at the same moment, or while the job
/// of the minute runs, it pages nobody twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn page_now_pages_at_once_and_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Low, &[]).await?;
        for policy in [payments, database] {
            w.hold(kind, record, policy).await?;
        }
        // Nothing starts what is held.
        w.run_job(0).await?;
        w.settle().await;
        assert!(w.people_notified(kind, record).await?.is_empty());

        let press = || {
            release_first_responder_holds_in_pg_with_feed(
                &w.pool,
                PROJECT,
                kind == Kind::Alert,
                record,
                "Dan Rather pressed Page now.",
                Utc::now(),
                Some(&w.run_feed),
            )
        };
        let (first, second, job) = tokio::join!(press(), press(), w.run_job(0));
        job?;
        assert_eq!(first? + second?, 2, "each held run is started by one press");
        let mut people = w.wait_for_people(kind, record, 2).await?;
        people.sort();
        assert_eq!(people, ["Ada", "Bob"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?.len(), 2);

        let entries = w.feed(kind, record).await?;
        let started: Vec<&String> = entries
            .iter()
            .filter(|entry| entry.contains("Page now"))
            .collect();
        assert_eq!(started.len(), 2, "{entries:?}");
        for policy in ["Payments", "Database"] {
            assert!(
                started.iter().any(|entry| entry.contains(policy)
                    && entry.ends_with("started paging early. Dan Rather pressed Page now.")),
                "{entries:?}"
            );
        }
    }
    Ok(())
}

/// A record whose page OneUptime AI holds is raised to the project's highest severity: it pages
/// at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_record_raised_to_the_highest_severity_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Low, &[]).await?;
        w.hold(kind, record, policy).await?;
        raise(&w, kind, record).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?.len(), 1);
    }
    Ok(())
}

/// Two severities share the top number of the project's list: a record raised to either has the
/// highest one, so its page goes out, though its rule would let OneUptime AI go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_record_raised_to_either_of_two_highest_severities_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let table = kind.table();
        let critical = kind.severity(Severity::Critical);
        let outage = Uuid::from_u128(1);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}Severity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               SELECT $1, 1, "projectId", 'Outage', 'outage', "color", "order"
               FROM "{table}Severity" WHERE "_id" = $2"#
        )))
        .bind(outage)
        .bind(critical)
        .execute(&w.pool)
        .await?;
        let mut records = Vec::new();
        for severity in [critical, outage] {
            let record = w.open(kind, Severity::Low, &[]).await?;
            w.hold(kind, record, policy).await?;
            records.push((record, severity));
        }
        // Written after the records, so that it is not asked about them. It is for all severities.
        let holds = "After OneUptime AI";
        w.on_call_rule(kind, "Let AI try first", holds, Severity::Low, &[policy])
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{table}OnCallRule{table}Severity""#
        )))
        .execute(&w.pool)
        .await?;
        for (record, severity) in records {
            let raised = json!({ kind.severity_column(): severity });
            w.change(table, record, raised).await?;
            assert_eq!(
                w.wait_for_people(kind, record, 1).await?,
                ["Ada"],
                "{kind:?}, {severity}"
            );
        }
    }
    Ok(())
}

/// The on-call rule that lets OneUptime AI go first is changed, switched off or deleted: the
/// pages of its policies go out at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_that_stops_holding_pages_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let rules = format!("{}OnCallRule", kind.table());
        for change in [
            Some(json!({ "whenToPage": "Right Away" })),
            Some(json!({ "isEnabled": false })),
            None,
        ] {
            let rule = w
                .on_call_rule(
                    kind,
                    "Let AI try first",
                    "After OneUptime AI",
                    Severity::Low,
                    &[policy],
                )
                .await?;
            // Written past the hooks, so that the rule is not asked about it.
            let record = w.open(kind, Severity::Critical, &[]).await?;
            w.hold(kind, record, policy).await?;
            match &change {
                Some(change) => w.change(&rules, rule, change.clone()).await?,
                None => w.delete(&rules, rule).await?,
            }
            assert_eq!(
                w.wait_for_people(kind, record, 1).await?,
                ["Ada"],
                "{kind:?}, {change:?}"
            );
        }
    }
    Ok(())
}

/// An incident that waits for working hours is raised to a severity whose rule pages right
/// away: its policy pages at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_waited_for_working_hours_pages_at_once_when_a_rule_lets_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    // Hours that begin in two hours, whenever the test runs.
    let hour = |hours: i64| (Utc::now() + Duration::hours(hours)).hour();
    let hours = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(hour(2), 0, 0),
            end_time: WallClockTime::new(hour(4), 0, 0),
        }),
        weekly_restriction_times: Vec::new(),
    };
    for (kind, rules) in [
        (Kind::Incident, OnCallRuleKind::Incident),
        (Kind::Alert, OnCallRuleKind::Alert),
    ] {
        let rule = w
            .on_call_rule(kind, "Low", "Working Hours", Severity::Low, &[policy])
            .await?;
        w.store
            .upsert_on_call_rule(OnCallRuleRecord {
                id: rule.to_string(),
                project_id: PROJECT.to_string(),
                kind: rules,
                name: "Low".to_string(),
                is_enabled: true,
                when_to_page: OnCallRuleWhenToPage::WorkingHours,
                working_hours: Some(hours.clone()),
                working_hours_timezone: Some("UTC".to_string()),
                working_hours_holiday_calendar_id: None,
                ai_hold_time_in_minutes: None,
                on_call_duty_policy_ids: vec![policy.to_string()],
            })
            .await?;
        w.on_call_rule(
            kind,
            "Critical",
            "Right Away",
            Severity::Critical,
            &[policy],
        )
        .await?;
        let record = w.open(kind, Severity::Low, &[]).await?;
        w.run_job(0).await?;
        w.settle().await;
        let runs = w.runs(kind, record).await?;
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].status, "Waiting", "{runs:?}");
        assert!(w.people_notified(kind, record).await?.is_empty());

        raise(&w, kind, record).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?.len(), 1);
        assert_eq!(w.runs(kind, record).await?.len(), 1);
    }
    Ok(())
}

/// Raises the record to the project's highest severity.
async fn raise(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    w.change(
        kind.table(),
        record,
        json!({ kind.severity_column(): kind.severity(Severity::Critical) }),
    )
    .await
}

/// A run held since an hour ago that somebody lets go now, which nobody tells the feed of yet.
async fn hold_and_let_go(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    policy: Uuid,
) -> TestResult<DateTime<Utc>> {
    w.hold(kind, record, policy).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "createdAt" = now() - interval '1 hour'
           WHERE "{}" = $1"#,
        kind.triggered_by()
    )))
    .bind(record)
    .execute(&w.pool)
    .await?;
    let let_go_at = Utc::now();
    release_first_responder_holds_in_pg_with_feed(
        &w.pool,
        PROJECT,
        kind == Kind::Alert,
        record,
        "Dan Rather pressed Page now.",
        let_go_at,
        None,
    )
    .await?;
    Ok(let_go_at)
}
