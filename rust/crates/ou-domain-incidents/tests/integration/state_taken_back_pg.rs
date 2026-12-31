//! A state set by mistake is put right by deleting its row from the record's state timeline. What
//! an acknowledgement or a resolve had ended goes on then: each policy with the level that is due
//! next, each person with the rest of their notification rules (#17698).

use crate::on_call_world::{
    signed_in, without_links, Kind, Line, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT,
    DAN, FAY, PROJECT,
};
use chrono::{Duration, Utc};
use ou_db_pg::testing::ToldWorkflows;
use serde_json::{json, Value};
use uuid::Uuid;

/// What a run says that waited, and whose record was handled first.
const NEVER_PAGED: &str =
    "Execution completed without paging because incident is acknowledged or resolved.";

const fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "incident",
        Kind::Alert => "alert",
        Kind::IncidentEpisode => "incident episode",
        Kind::AlertEpisode => "alert episode",
    }
}

/// Deletes the row that moved the record to `state`, as the State Timeline page does.
pub(crate) async fn take_back(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    state: State,
) -> TestResult {
    let (table, record_column, state_column) = kind.state_timeline();
    let row: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}"
           WHERE "{record_column}" = $1 AND "{state_column}" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(record)
    .bind(kind.state(state))
    .fetch_one(&w.pool)
    .await?;
    w.delete(table, row).await?;
    w.settle().await;
    Ok(())
}

/// Whatever happened about the record until now happened half an hour earlier.
async fn half_an_hour_passes(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let (timeline, record_column, _) = kind.state_timeline();
    let about = kind.triggered_by();
    for (table, column, times) in [
        (
            "OnCallDutyPolicyExecutionLog",
            about,
            &["createdAt", "lastEscalationRuleExecutedAt"][..],
        ),
        ("UserOnCallLog", about, &["createdAt"][..]),
        (timeline, record_column, &["createdAt", "startsAt"][..]),
    ] {
        let earlier: Vec<String> = times
            .iter()
            .map(|time| format!(r#""{time}" = "{time}" - interval '30 minutes'"#))
            .collect();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET {} WHERE "{column}" = $1"#,
            earlier.join(", ")
        )))
        .bind(record)
        .execute(&w.pool)
        .await?;
    }
    Ok(())
}

/// The jobs that move runs and pages on, for as many minutes.
async fn minutes_pass(w: &OnCallWorld, minutes: usize) -> TestResult {
    for _ in 0..minutes {
        w.run_job(0).await?;
        w.person_page_job(0).await?;
        w.settle().await;
    }
    Ok(())
}

/// The names of the record's policies, with the status of each one's run.
async fn statuses(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<(String, String)>> {
    let mut runs: Vec<(String, String)> = w
        .runs(kind, record)
        .await?
        .into_iter()
        .map(|run| (run.policy, run.status))
        .collect();
    runs.sort();
    Ok(runs)
}

/// Each person's pages about the record: whose, their status and what they say.
async fn pages(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Vec<(String, String, Option<String>)>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT split_part(person."name", ' ', 1), page."status", page."statusMessage"
           FROM "UserOnCallLog" page JOIN "User" person ON person."_id" = page."userId"
           WHERE page."{}" = $1 AND page."acknowledgedAt" IS NULL
           ORDER BY 1, 2, 3"#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// What the policies' entries in the record's feed say, without their links.
async fn feed(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let entries = w.feed(kind, record).await?;
    Ok(entries.iter().map(|entry| without_links(entry)).collect())
}

fn owned(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(policy, status)| (policy.to_string(), status.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acknowledgement_taken_back_goes_on_with_what_it_ended_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // Ada is told once more a quarter of an hour after her page, unless she answered it.
    w.notify(ADA, 15).await?;
    let payments = w.policy("Payments", &[(&[ADA], 10), (&[BOB], 10)]).await?;
    // It pages Ada too, and leaves her to the page she has.
    let search = w.policy("Search", &[(&[ADA], 60)]).await?;
    for kind in Kind::ALL {
        let record = w
            .open(kind, Severity::Critical, &[payments, search])
            .await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        let open_pages = pages(&w, kind, record).await?;
        assert_eq!(open_pages.len(), 2, "{kind:?}: {open_pages:?}");

        w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
            .await?;
        half_an_hour_passes(&w, kind, record).await?;
        minutes_pass(&w, 2).await?;
        let ended = owned(&[
            ("Payments", "Execution Completed"),
            ("Search", "Execution Completed"),
        ]);
        assert_eq!(statuses(&w, kind, record).await?, ended, "{kind:?}");
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");

        take_back(&w, kind, record, State::Acknowledged).await?;
        let paging = owned(&[("Payments", "Executing"), ("Search", "Executing")]);
        assert_eq!(statuses(&w, kind, record).await?, paging, "{kind:?}");
        assert_eq!(pages(&w, kind, record).await?, open_pages, "{kind:?}");
        let said = feed(&w, kind, record).await?;
        for policy in ["Payments", "Search"] {
            let goes_on = format!(
                "On-call policy **{policy}** goes on paging: the {} is no longer acknowledged.",
                noun(kind)
            );
            assert_eq!(
                said.iter().filter(|entry| **entry == goes_on).count(),
                1,
                "{said:?}"
            );
        }

        // Nobody is paged for a second time by the level that had paged them. Bob's turn has
        // come, and so has Ada's later notification.
        minutes_pass(&w, 3).await?;
        let mut people = w.people_notified(kind, record).await?;
        people.sort();
        assert_eq!(people, ["Ada", "Ada", "Bob"], "{kind:?}");

        // The next acknowledgement ends it for good.
        w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
            .await?;
        assert_eq!(statuses(&w, kind, record).await?, ended, "{kind:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_had_ended_by_itself_stays_over_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::Incident;
    w.notify(ADA, 15).await?;
    let payments = w.policy("Payments", &[(&[ADA], 10), (&[FAY], 10)]).await?;
    let archived = w.policy("Archived", &[(&[BOB], 10), (&[FAY], 10)]).await?;
    let one_level = w.policy("One level", &[(&[CAT], 1)]).await?;
    let record = w
        .open(kind, Severity::Critical, &[payments, archived, one_level])
        .await?;
    w.wait_for_people(kind, record, 3).await?;
    w.settle().await;
    // Ada escalates her page, and nobody answers the policy with one level.
    let ada_s_run = w
        .runs(kind, record)
        .await?
        .into_iter()
        .find(|run| run.policy == "Payments")
        .ok_or("no run pages Ada")?;
    w.engine()
        .pass_on_execution(&ada_s_run.id.to_string(), &ADA.to_string(), None)
        .await?;
    // Her own notifications are passed on with it.
    w.wait_for_people(kind, record, 3).await?;
    let mut people = w.people_notified(kind, record).await?;
    people.sort();
    assert_eq!(people, ["Bob", "Cat", "Fay"]);
    w.run_job(2).await?;
    w.settle().await;
    let before = w.runs(kind, record).await?;
    let ended_itself = |policy: &str| {
        before
            .iter()
            .find(|run| run.policy == policy)
            .map(|run| run.message.clone())
    };

    w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
        .await?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(archived)
        .execute(&w.pool)
        .await?;
    half_an_hour_passes(&w, kind, record).await?;
    take_back(&w, kind, record, State::Acknowledged).await?;
    assert_eq!(
        statuses(&w, kind, record).await?,
        owned(&[
            ("Archived", "Execution Completed"),
            ("One level", "Execution Completed"),
            ("Payments", "Executing"),
        ])
    );
    let after = w.runs(kind, record).await?;
    let one_level_said = after
        .iter()
        .find(|run| run.policy == "One level")
        .map(|run| run.message.clone());
    assert_eq!(one_level_said, ended_itself("One level"));
    let said = feed(&w, kind, record).await?;
    assert_eq!(
        said.iter()
            .filter(|entry| entry.contains("goes on"))
            .collect::<Vec<_>>(),
        ["On-call policy **Payments** goes on paging: the incident is no longer acknowledged."]
    );

    // Nobody was paged again, and Ada's later notification went with the page she escalated.
    minutes_pass(&w, 3).await?;
    let mut people = w.people_notified(kind, record).await?;
    people.sort();
    assert_eq!(people, ["Bob", "Cat", "Fay"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resolve_taken_back_leaves_what_the_acknowledgement_ended_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 10), (&[BOB], 10)]).await?;
    w.page_again_after(payments, 45).await?;
    let by_hand = w.policy("By hand", &[(&[CAT], 10), (&[FAY], 10)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[payments]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let dan = signed_in(DAN);
        w.move_to(kind, record, State::Acknowledged, &dan).await?;
        // Dan wants more people at it: these go on until one of them answers.
        w.start_policy(kind, record, by_hand, &dan).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        half_an_hour_passes(&w, kind, record).await?;

        w.move_to(kind, record, State::Resolved, &signed_in(BOB))
            .await?;
        let ended = "Execution Completed";
        assert_eq!(
            statuses(&w, kind, record).await?,
            owned(&[("By hand", ended), ("Payments", ended)])
        );
        take_back(&w, kind, record, State::Resolved).await?;
        assert_eq!(
            statuses(&w, kind, record).await?,
            owned(&[("By hand", "Executing"), ("Payments", ended)]),
            "{kind:?}"
        );
        let said = feed(&w, kind, record).await?;
        assert_eq!(
            said.iter()
                .filter(|entry| entry.contains("goes on"))
                .collect::<Vec<_>>(),
            [&format!(
                "On-call policy **By hand** goes on paging: the {} is no longer resolved.",
                noun(kind)
            )]
        );
        minutes_pass(&w, 3).await?;
        let paged = ["Ada", "Cat", "Fay"];
        assert_eq!(w.people_notified(kind, record).await?, paged, "{kind:?}");

        // 30 of the 45 minutes since Dan acknowledged it are over.
        w.page_again_job(14).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, paged, "{kind:?}");
        w.page_again_job(16).await?;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Ada", "Cat", "Fay", "Dan", "Ada"],
            "{kind:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_that_waited_waits_on_and_one_held_for_ai_pages_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::Incident;
    let hours = w.policy("Hours", &[(&[ADA], 10)]).await?;
    let ai = w.policy("AI", &[(&[BOB], 10)]).await?;
    let record = w.open(kind, Severity::Critical, &[]).await?;
    let starts_at = Utc::now() + Duration::hours(3);
    let waiting = |policy: Uuid, ai_hold: Option<&str>| {
        json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": policy,
            kind.triggered_by(): record,
            "userNotificationEventType": kind.event_type(),
            "pagingStartsAt": starts_at.to_rfc3339(),
            "aiHoldOutcome": ai_hold,
        })
    };
    let runs = "OnCallDutyPolicyExecutionLog";
    let told = ToldWorkflows::install(&w.pool);
    // The states of a run that the workflows waiting for it start on.
    let told_of = |run: Uuid| -> Vec<Value> {
        (told.updated(runs).iter())
            .filter(|(id, _)| *id == run.to_string())
            .filter_map(|(_, columns)| columns.get("status").cloned())
            .collect()
    };
    let hours_run = w.create_row(runs, waiting(hours, None)).await?;
    let ai_run = w.create_row(runs, waiting(ai, Some("Holding"))).await?;
    w.settle().await;
    let waited_with = w.runs(kind, record).await?;
    w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
        .await?;
    minutes_pass(&w, 1).await?;
    for run in w.runs(kind, record).await? {
        assert_eq!(
            (run.status.as_str(), run.message.as_str()),
            ("Execution Completed", NEVER_PAGED),
            "{}",
            run.policy
        );
    }

    take_back(&w, kind, record, State::Acknowledged).await?;
    let how: Vec<(Uuid, String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "_id", "status", "aiHoldOutcome", "pagingStartsAt" > now() + interval '1 hour'
           FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1
           ORDER BY "status""#,
    )
    .bind(record)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        how,
        [
            (
                ai_run,
                "Executing".to_string(),
                Some("Handed off".to_string()),
                false
            ),
            (hours_run, "Waiting".to_string(), None, true),
        ]
    );
    let message_of = |runs: &[crate::on_call_world::Run]| {
        runs.iter()
            .find(|run| run.id == hours_run)
            .map(|run| run.message.clone())
    };
    assert_eq!(
        message_of(&w.runs(kind, record).await?),
        message_of(&waited_with)
    );
    let said = feed(&w, kind, record).await?;
    for entry in [
        "On-call policy **Hours** goes on waiting to page: the incident is no longer acknowledged.",
        "On-call policy **AI** started paging early. The incident is no longer acknowledged.",
    ] {
        assert!(said.iter().any(|said| said == entry), "{said:?}");
    }

    // A run that waits, or ended before it paged, says so to no workflow.
    assert_eq!(told_of(ai_run), ["Executing"]);
    assert!(told_of(hours_run).is_empty());

    minutes_pass(&w, 1).await?;
    assert_eq!(w.people_notified(kind, record).await?, ["Bob"]);
    w.run_job_at(starts_at + Duration::minutes(1)).await?;
    w.settle().await;
    assert_eq!(w.people_notified(kind, record).await?, ["Bob", "Ada"]);
    // Bob's ten minutes were over long ago, and his was the only level.
    assert_eq!(told_of(ai_run), ["Executing", "Execution Completed"]);
    assert_eq!(told_of(hours_run), ["Executing"]);
    Ok(())
}

/// Pages that only an answer ends go on when the answer was the mistake, and stay over when
/// somebody else had answered them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_goes_with_the_acknowledgement_it_made_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::Alert;
    let policy = w.policy("By hand", &[(&[ADA], 10), (&[BOB], 10)]).await?;
    for ada_acknowledges in [true, false] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let run = w
            .start_policy(kind, record, policy, &signed_in(DAN))
            .await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        if !ada_acknowledges {
            w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
                .await?;
        }
        w.engine()
            .acknowledge_execution(&run.to_string(), &ADA.to_string())
            .await?;
        half_an_hour_passes(&w, kind, record).await?;
        take_back(&w, kind, record, State::Acknowledged).await?;
        minutes_pass(&w, 3).await?;

        let (status, answered_by): (String, Option<Uuid>) = sqlx::query_as(
            r#"SELECT "status", "acknowledgedByUserId" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&w.pool)
        .await?;
        let people = w.people_notified(kind, record).await?;
        if ada_acknowledges {
            assert_eq!((status.as_str(), answered_by), ("Executing", None));
            assert_eq!(people, ["Ada", "Bob"]);
        } else {
            assert_eq!(
                (status.as_str(), answered_by),
                ("Execution Completed", Some(ADA))
            );
            assert_eq!(people, ["Ada"]);
        }
    }
    Ok(())
}

/// Ada answers her page, and so the one of a policy that had left her to it. When that is taken
/// back, the policies' logs say of her what they said before, and her level counts her again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_policies_logs_forget_an_answer_that_is_taken_back_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w
        .policy("Payments", &[(&[ADA, BOB], 60), (&[CAT], 60)])
        .await?;
    let search = w.policy("Search", &[(&[ADA], 60)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[payments]).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        w.start_policy(kind, record, search, &ou_db_pg::InteractionProps::root())
            .await?;
        w.levels_paged().await?;
        w.settle().await;
        let lines = async || {
            let mut lines = w.lines(kind, record).await?;
            lines.sort();
            TestResult::Ok(lines)
        };
        let paged = lines().await?;
        let of_ada = |status: &str| {
            let is_hers = |line: &&Line| line.person.as_deref() == Some("Ada");
            let policies = paged.iter().filter(is_hers);
            let policies = policies.filter(|line| line.status == status);
            policies.map(|line| line.policy.clone()).collect::<Vec<_>>()
        };
        assert_eq!(of_ada("Notification Sent"), [Some("Payments".to_string())]);
        assert_eq!(of_ada("Already Paged"), [Some("Search".to_string())]);

        let run = w.runs(kind, record).await?[0].id.to_string();
        w.engine()
            .acknowledge_execution(&run, &ADA.to_string())
            .await?;
        w.settle().await;
        let answered = lines().await?;
        let answered = answered
            .iter()
            .filter(|line| line.status == "Successfully Acknowledged");
        assert_eq!(answered.count(), 2, "{kind:?}");

        take_back(&w, kind, record, State::Acknowledged).await?;
        assert_eq!(lines().await?, paged, "{kind:?}");
        let escalated = w
            .engine()
            .pass_on_execution(&run, &BOB.to_string(), None)
            .await?;
        let result = escalated.result.ok_or("Bob could not escalate")?;
        let expected = ou_domain_incidents::escalation::PassOnOutcomeKind::OthersStillPaged;
        assert_eq!(result.outcome, expected);
        assert_eq!(result.still_paged_names, ["Ada Lovelace"], "{kind:?}");

        // The job that would take these runs up again is not run here.
        w.move_to(kind, record, State::Resolved, &signed_in(CAT))
            .await?;
        w.settle().await;
    }
    Ok(())
}
