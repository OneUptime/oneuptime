//! Pages that wait for OneUptime AI (#17297). An on-call rule set to After OneUptime AI holds its
//! pages only while OneUptime AI can do something about the record. The record's feed says what
//! the page waits for, or why it does not wait, and an outage or the project's own switches let
//! every held page go.

use crate::on_call_world::{
    first_responder, run_sql, without_links, Kind, OnCallWorld, Severity, Site, State, TestResult,
    ADA, BOB, CAT, PROJECT,
};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::RecordOnCallPolicyStarter;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const KINDS: [Kind; 2] = [Kind::Incident, Kind::Alert];

/// Pages `policy` about new incidents and alerts of either severity, after OneUptime AI.
async fn after_ai(w: &OnCallWorld, policy: Uuid) -> TestResult {
    for kind in KINDS {
        for severity in [Severity::Critical, Severity::Low] {
            w.on_call_rule(kind, "AI first", "After OneUptime AI", severity, &[policy])
                .await?;
        }
    }
    Ok(())
}

/// What the record's feed says of its on-call policies.
async fn feed(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let entries = w.feed(kind, record).await?;
    Ok(entries.iter().map(|entry| without_links(entry)).collect())
}

/// How many entries of the record's feed are `entry`.
async fn times_said(w: &OnCallWorld, kind: Kind, record: Uuid, entry: &str) -> TestResult<usize> {
    let entries = feed(w, kind, record).await?;
    Ok(entries.iter().filter(|said| *said == entry).count())
}

/// The record's one page waits for OneUptime AI, and nobody was notified. What its run says.
async fn is_held(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<String> {
    w.settle().await;
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 1, "{kind:?}: {runs:?}");
    assert_eq!(runs[0].status, "Waiting", "{kind:?}: {runs:?}");
    assert!(w.people_notified(kind, record).await?.is_empty());
    Ok(runs[0].message.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_held_for_ai_says_until_when_and_goes_out_then() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    after_ai(&w, policy).await?;
    let site = w.site().await?;
    for kind in KINDS {
        let opened = Utc::now();
        let record = w.open_at(kind, Severity::Low, site).await?;
        w.run_job(0).await?;
        let message = is_held(&w, kind, record).await?;
        let paging_starts: DateTime<Utc> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "pagingStartsAt" FROM "OnCallDutyPolicyExecutionLog" WHERE "{}" = $1"#,
            kind.triggered_by()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?;
        let waits = paging_starts - opened;
        assert!(waits >= Duration::minutes(10) && waits < Duration::minutes(11));
        assert_eq!(
            message,
            format!(
                "Waiting for OneUptime AI. Paging starts {} (UTC) unless it resolves this.",
                paging_starts.format("%a %H:%M")
            )
        );
        assert_eq!(
            feed(&w, kind, record).await?,
            [format!(
                "On-call policy **Payments** is not paging yet. {message}"
            )]
        );

        w.run_job(11).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
    }
    Ok(())
}

/// The feed says why AI does not hold the page of a rule that lets it try first, once. It says
/// nothing of a page that no such rule started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_ai_may_not_hold_goes_out_at_once_and_the_feed_says_why() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let of_no_rule = w.policy("Database", &[(&[ADA], 30)]).await?;
    for kind in KINDS {
        let record = w.open(kind, Severity::Critical, &[of_no_rule]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let entries = feed(&w, kind, record).await?;
        assert!(
            !entries.iter().any(|entry| entry.contains("OneUptime AI")),
            "{entries:?}"
        );
    }
    after_ai(&w, policy).await?;
    let site = w.site().await?;
    for (kind, noun) in [(Kind::Incident, "incident"), (Kind::Alert, "alert")] {
        let record = w.open_at(kind, Severity::Critical, site).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        let why = format!(
            "**OneUptime AI did not hold this page.** This {noun} has the project's highest severity. The on-call policies paged right away."
        );
        assert_eq!(times_said(&w, kind, record, &why).await?, 1);
    }
    Ok(())
}

/// With the fourth incident or alert within five minutes, people take every page that waits for
/// OneUptime AI in the project, and the fourth does not wait at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outage_lets_every_held_page_of_the_project_go() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    after_ai(&w, policy).await?;
    let site = w.site().await?;
    // A page of another project waits too.
    let (elsewhere, its_run) = (Uuid::new_v4(), Uuid::new_v4());
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{elsewhere}', 1, 'Globex', 'globex');
               INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "status", "statusMessage",
                   "userNotificationEventType", "pagingStartsAt", "aiHoldOutcome")
               VALUES ('{its_run}', 1, '{elsewhere}', 'Waiting', 'Waiting for OneUptime AI.', 'Incident Created',
                   now() + interval '10 minutes', 'Holding');"#
        ),
    )
    .await?;

    let mut held = Vec::new();
    for kind in [Kind::Incident, Kind::Alert, Kind::Incident] {
        held.push((kind, w.open_at(kind, Severity::Low, site).await?));
    }
    for (kind, record) in &held {
        is_held(&w, *kind, *record).await?;
    }

    let fourth = w.open_at(Kind::Alert, Severity::Low, site).await?;
    assert_eq!(w.wait_for_people(Kind::Alert, fourth, 1).await?, ["Ada"]);
    for (kind, record) in held {
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        let early = "On-call policy **Payments** started paging early. 4 alerts and incidents opened within 5 minutes, which looks like an outage.";
        assert_eq!(times_said(&w, kind, record, early).await?, 1);
        assert_eq!(w.runs(kind, record).await?.len(), 1);
    }
    let why = "**OneUptime AI did not hold this page.** 3 other alerts and incidents opened within 5 minutes, which looks like an outage. The on-call policies paged right away.";
    assert_eq!(times_said(&w, Kind::Alert, fourth, why).await?, 1);
    let status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(its_run)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(status, "Waiting");
    Ok(())
}

/// The project turns OneUptime AI off, or its fixing of new incidents or of new alerts: the pages
/// that wait for it go out at once. Turned on, nothing changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn held_pages_go_out_when_the_project_turns_ai_off() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let alert = w.open(Kind::Alert, Severity::Low, &[]).await?;
    for (person, switch, stops, reason) in [
        (
            ADA,
            "enableAi",
            &KINDS[..],
            "OneUptime AI was turned off for this project.",
        ),
        (
            BOB,
            "enableAutomaticIncidentRemediation",
            &[Kind::Incident],
            "Fixing new incidents automatically was turned off.",
        ),
        (
            CAT,
            "enableAutomaticAlertRemediation",
            &[Kind::Alert],
            "Fixing new alerts automatically was turned off.",
        ),
    ] {
        let policy = w.policy(switch, &[(&[person], 30)]).await?;
        let early = format!("On-call policy **{switch}** started paging early. {reason}");
        for (kind, record) in [(Kind::Incident, incident), (Kind::Alert, alert)] {
            w.hold(kind, record, policy).await?;
        }
        for turned_on in [true, false] {
            w.change("Project", PROJECT, json!({ switch: turned_on }))
                .await?;
            w.settle().await;
            for (kind, record) in [(Kind::Incident, incident), (Kind::Alert, alert)] {
                let goes_out = !turned_on && stops.contains(&kind);
                let said = times_said(&w, kind, record, &early).await?;
                assert_eq!(said, usize::from(goes_out), "{switch} {turned_on} {kind:?}");
                let waits = w
                    .runs(kind, record)
                    .await?
                    .iter()
                    .any(|run| run.policy == switch && run.status == "Waiting");
                assert_eq!(waits, !goes_out, "{switch} {turned_on} {kind:?}");
            }
        }
    }
    assert_eq!(
        w.wait_for_people(Kind::Incident, incident, 2).await?,
        ["Ada", "Bob"]
    );
    // The alert's page of the second round had stayed: only the third switch is about alerts.
    let mut people = w.wait_for_people(Kind::Alert, alert, 3).await?;
    people.sort();
    assert_eq!(people, ["Ada", "Bob", "Cat"]);
    Ok(())
}

/// Takes over a record whose server stopped before it paged about it: only the record itself was
/// written.
async fn taken_over(
    w: &OnCallWorld,
    kind: Kind,
    severity: Severity,
    site: Site,
) -> TestResult<Uuid> {
    let record = Uuid::new_v4();
    let Site { monitor, cluster } = site;
    let (severity, state) = (kind.severity(severity), kind.state(State::Created));
    let sql = if kind == Kind::Incident {
        format!(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{record}', 1, '{PROJECT}', 'Checkout down', '{record}', '{state}', '{severity}');
               INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{record}', '{monitor}');
               INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ('{record}', '{cluster}');"#
        )
    } else {
        format!(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId")
               VALUES ('{record}', 1, '{PROJECT}', 'Checkout down', '{state}', '{severity}', '{monitor}');
               INSERT INTO "AlertKubernetesCluster" ("alertId", "kubernetesClusterId") VALUES ('{record}', '{cluster}');"#
        )
    };
    run_sql(&w.pool, sql).await?;
    FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        w.run_feed.clone(),
    )
    .with_first_responder(first_responder())
    .start_policies_for_record(kind.table(), PROJECT, record)
    .await?;
    Ok(record)
}

/// A record whose server stopped before it paged about it is paged about as any new one is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_is_taken_over_is_treated_as_a_new_one() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    after_ai(&w, policy).await?;
    let site = w.site().await?;
    let mut held = Vec::new();
    for kind in KINDS {
        let record = taken_over(&w, kind, Severity::Low, site).await?;
        let message = is_held(&w, kind, record).await?;
        let waits = format!("On-call policy **Payments** is not paging yet. {message}");
        assert_eq!(feed(&w, kind, record).await?, [waits]);
        held.push((kind, record));
    }

    let critical = taken_over(&w, Kind::Incident, Severity::Critical, site).await?;
    assert_eq!(
        w.wait_for_people(Kind::Incident, critical, 1).await?,
        ["Ada"]
    );
    w.settle().await;
    let why = "**OneUptime AI did not hold this page.** This incident has the project's highest severity. The on-call policies paged right away.";
    assert_eq!(times_said(&w, Kind::Incident, critical, why).await?, 1);

    taken_over(&w, Kind::Alert, Severity::Low, site).await?;
    for (kind, record) in held {
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
    }
    Ok(())
}
