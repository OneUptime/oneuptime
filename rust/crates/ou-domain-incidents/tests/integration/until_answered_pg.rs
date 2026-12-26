//! What a person started, an observer's page and a page again go on until one of the people they
//! paged answers, or the record is resolved: somebody else acknowledging the record is no answer
//! (#17024). What OneUptime started is over for everybody then.

use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Page, Severity, State, TestResult, ADA, BOB, CAT, DAN, FAY,
    PROJECT, SECRET,
};
use axum::body::to_bytes;
use axum::http::Method;
use chrono::Utc;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, PassOnRefusal,
};
use ou_domain_incidents::link_pages::render_acknowledge_page;
use ou_domain_incidents::page_links::sign_page_link_token;
use serde_json::json;
use uuid::Uuid;

/// Has Ada and Bob told again five, ten and fifteen minutes after each page of theirs.
async fn tell_them_again(w: &OnCallWorld) -> TestResult {
    for person in [ADA, BOB] {
        for minutes in [5, 10, 15] {
            w.notify(person, minutes).await?;
        }
    }
    Ok(())
}

/// Whom the notifications about the record went to, by name.
async fn told(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let mut people = w.people_notified(kind, record).await?;
    people.sort();
    Ok(people)
}

/// Who answered the page of each person about the record.
async fn answers(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Vec<(String, Option<String>)>> {
    Ok(w.pages(kind, record)
        .await?
        .into_iter()
        .map(|page| (page.person, page.answered_by))
        .collect())
}

/// Each run of the record, whether it still pages.
async fn still_paging(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<bool>> {
    Ok(w.runs(kind, record)
        .await?
        .iter()
        .map(|run| run.status == "Executing")
        .collect())
}

const fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "incident",
        Kind::Alert => "alert",
        Kind::IncidentEpisode => "incident episode",
        Kind::AlertEpisode => "alert episode",
    }
}

fn nobody_answered(people: &[&str]) -> Vec<(String, Option<String>)> {
    people
        .iter()
        .map(|person| ((*person).to_string(), None))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_started_by_hand_goes_on_when_somebody_else_acknowledges() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let policy = w.policy("Database", &[(&[ADA, BOB], 60)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        w.start_policy(kind, record, policy, &signed_in(DAN))
            .await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        w.person_page_job(5).await?;
        w.person_page_job(10).await?;
        assert_eq!(
            told(&w, kind, record).await?,
            ["Ada", "Ada", "Ada", "Bob", "Bob", "Bob"],
            "{kind:?}"
        );
        assert_eq!(still_paging(&w, kind, record).await?, [true], "{kind:?}");
        assert_eq!(
            answers(&w, kind, record).await?,
            nobody_answered(&["Ada", "Bob"]),
            "{kind:?}"
        );

        w.move_to(kind, record, State::Resolved, &signed_in(CAT))
            .await?;
        w.person_page_job(15).await?;
        assert_eq!(told(&w, kind, record).await?.len(), 6, "{kind:?}");
        assert_eq!(still_paging(&w, kind, record).await?, [false], "{kind:?}");
        let over = |person: &str| Page {
            person: person.to_string(),
            status: "Completed".to_string(),
            message: format!("Execution completed because {} is resolved.", noun(kind)),
            answered_by: None,
        };
        assert_eq!(w.pages(kind, record).await?, [over("Ada"), over("Bob")]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_a_policy_started_by_hand_paged_answers_by_acknowledging_the_record() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let policy = w
        .policy("Database", &[(&[ADA, BOB], 5), (&[FAY], 5)])
        .await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        w.start_policy(kind, record, policy, &signed_in(DAN))
            .await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        w.move_to(kind, record, State::Acknowledged, &signed_in(ADA))
            .await?;
        assert_eq!(still_paging(&w, kind, record).await?, [false], "{kind:?}");
        w.person_page_job(5).await?;
        w.run_job(6).await?;
        w.settle().await;
        assert_eq!(told(&w, kind, record).await?, ["Ada", "Bob"], "{kind:?}");
        let pages = w.pages(kind, record).await?;
        assert_eq!(pages[0].answered_by.as_deref(), Some("Ada"), "{kind:?}");
        assert_eq!(
            pages[1],
            Page {
                person: "Bob".to_string(),
                status: "Completed".to_string(),
                message: "Execution completed because this page is acknowledged.".to_string(),
                answered_by: None,
            },
            "{kind:?}"
        );
    }
    Ok(())
}

/// "Acknowledged" is not the last state before "Resolved": whoever is paged into an incident a
/// colleague acknowledged says they are on it by moving it on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_an_acknowledged_record_on_answers_ones_own_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Database", &[(&[ADA, BOB], 60)]).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[]).await?;
    w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
        .await?;
    w.start_policy(kind, record, policy, &signed_in(CAT))
        .await?;
    w.wait_for_people(kind, record, 2).await?;
    w.settle().await;
    w.move_to(kind, record, State::Investigating, &signed_in(BOB))
        .await?;
    assert_eq!(still_paging(&w, kind, record).await?, [false]);
    assert_eq!(
        answers(&w, kind, record).await?,
        [
            ("Ada".to_string(), None),
            ("Bob".to_string(), Some("Bob".to_string())),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observers_are_told_until_they_say_they_have_seen_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let policy = w.policy("Management", &[(&[ADA], 60)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        w.create_row(
            "OnCallDutyPolicyExecutionLog",
            json!({
                "projectId": PROJECT,
                "onCallDutyPolicyId": policy,
                kind.triggered_by(): record,
                "userNotificationEventType": kind.event_type(),
                "isObserverPage": true,
            }),
        )
        .await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        w.person_page_job(5).await?;
        w.person_page_job(10).await?;
        assert_eq!(told(&w, kind, record).await?, ["Ada"; 3], "{kind:?}");
        assert_eq!(
            answers(&w, kind, record).await?,
            nobody_answered(&["Ada"]),
            "{kind:?}"
        );
        // Whoever moves it on has seen it.
        w.move_to(kind, record, State::Investigating, &signed_in(ADA))
            .await?;
        w.person_page_job(15).await?;
        assert_eq!(told(&w, kind, record).await?.len(), 3, "{kind:?}");
    }
    Ok(())
}

/// Page someone, without a policy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_a_person_paged_is_told_until_they_answer() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[]).await?;
    let page = w
        .engine()
        .start_direct_page(DirectPageRequest {
            project_id: PROJECT.to_string(),
            about: DirectPageAbout::Incident {
                id: record.to_string(),
            },
            title: "Checkout down".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![ADA.to_string()],
                ..DirectPageTargets::default()
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "triggeredByUserId" = $2 WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&page.execution_log_id)?)
    .bind(DAN)
    .execute(&w.pool)
    .await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
        .await?;
    w.person_page_job(5).await?;
    assert_eq!(told(&w, kind, record).await?, ["Ada", "Ada"]);

    w.engine()
        .acknowledge_execution(&page.execution_log_id, &ADA.to_string())
        .await?;
    w.person_page_job(10).await?;
    assert_eq!(told(&w, kind, record).await?.len(), 2);
    assert_eq!(
        answers(&w, kind, record).await?,
        [("Ada".to_string(), Some("Ada".to_string()))]
    );
    Ok(())
}

/// A page again asks whether they still work on what they acknowledged: moving the record on is no
/// answer to it, not even from whom it pages.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_again_goes_on_when_the_record_is_moved_on() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    w.page_again_after(policy, 5).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        w.move_to(kind, record, State::Acknowledged, &InteractionProps::root())
            .await?;
        w.page_again_job(6).await?;
        w.settle().await;
        assert_eq!(told(&w, kind, record).await?, ["Ada"; 2], "{kind:?}");
        w.move_to(kind, record, State::Investigating, &signed_in(ADA))
            .await?;
        // Five minutes after the page again, which came after six.
        w.person_page_job(11).await?;
        assert_eq!(told(&w, kind, record).await?, ["Ada"; 3], "{kind:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_oneuptime_started_is_over_and_answered_by_whoever_acknowledged() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let policy = w.policy("Payments", &[(&[ADA, BOB], 60)]).await?;
    for kind in Kind::ALL {
        for (acknowledges, answered) in [(CAT, None), (ADA, Some("Ada"))] {
            let record = w.open(kind, Severity::Critical, &[policy]).await?;
            w.wait_for_people(kind, record, 2).await?;
            w.settle().await;
            w.move_to(kind, record, State::Acknowledged, &signed_in(acknowledges))
                .await?;
            w.person_page_job(5).await?;
            assert_eq!(told(&w, kind, record).await?, ["Ada", "Bob"], "{kind:?}");
            assert_eq!(still_paging(&w, kind, record).await?, [false], "{kind:?}");
            let over = |person: &str, answered_by: Option<&str>| Page {
                person: person.to_string(),
                status: "Completed".to_string(),
                message: format!(
                    "Execution completed because {} is acknowledged.",
                    noun(kind)
                ),
                answered_by: answered_by.map(str::to_string),
            };
            assert_eq!(
                w.pages(kind, record).await?,
                [over("Ada", answered), over("Bob", None)],
                "{kind:?}"
            );
        }
    }
    Ok(())
}

/// Ada is paged once about a record by its own policy and by one started by hand. The page she got
/// is over when a colleague acknowledges, and the other goes on in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_merged_into_one_that_is_over_goes_on_by_itself() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    tell_them_again(&w).await?;
    let own = w.policy("Payments", &[(&[ADA], 60)]).await?;
    let by_hand = w.policy("Database", &[(&[ADA], 60)]).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[own]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        w.start_policy(kind, record, by_hand, &signed_in(DAN))
            .await?;
        w.settle().await;
        assert_eq!(told(&w, kind, record).await?, ["Ada"], "{kind:?}");
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        w.person_page_job(5).await?;
        assert_eq!(told(&w, kind, record).await?, ["Ada"; 2], "{kind:?}");
        assert_eq!(
            answers(&w, kind, record).await?,
            nobody_answered(&["Ada", "Ada"]),
            "{kind:?}"
        );
    }
    Ok(())
}

/// "Acknowledge again", in the Dashboard and the app: offered for what still pages the person once
/// their record is acknowledged, and only then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acknowledge_again_is_offered_for_what_goes_on_and_answers_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let by_hand = w.policy("Database", &[(&[ADA], 60)]).await?;
    let again = w.policy("Payments", &[(&[BOB], 60)]).await?;
    w.page_again_after(again, 5).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[again]).await?;
        w.start_policy(kind, record, by_hand, &signed_in(DAN))
            .await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        let (open_pages, acknowledge) = (
            format!("/on-call-page/pass-on/{}/{record}", kind.slug()),
            format!("/on-call-page/acknowledge/{}/{record}", kind.slug()),
        );
        // What each open page of `person` says of itself.
        let flags = |answer: serde_json::Value| -> Vec<(bool, bool)> {
            let pages = answer["pages"].as_array().cloned().unwrap_or_default();
            pages
                .iter()
                .map(|page| (page["isPageAgain"] == true, page["isAskedFor"] == true))
                .collect()
        };
        let asked = w.request(ADA, Method::GET, &open_pages).await?;
        assert_eq!(flags(asked), [(false, false)], "{kind:?}");

        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        w.page_again_job(6).await?;
        w.settle().await;
        let asked = w.request(ADA, Method::GET, &open_pages).await?;
        assert_eq!(flags(asked), [(true, true)], "{kind:?}");
        let asked = w.request(BOB, Method::GET, &open_pages).await?;
        assert_eq!(flags(asked), [(true, false)], "{kind:?}");
        for person in [ADA, BOB] {
            let answered = w.request(person, Method::POST, &acknowledge).await?;
            assert_eq!(answered, json!({ "acknowledged": 1 }), "{kind:?}");
            let answered = w.request(person, Method::POST, &acknowledge).await?;
            assert_eq!(answered, json!({ "acknowledged": 0 }), "{kind:?}");
            let asked = w.request(person, Method::GET, &open_pages).await?;
            assert_eq!(flags(asked), [], "{kind:?}");
        }
    }
    Ok(())
}

/// Whether the page the link of Ada's notification opens offers to acknowledge it.
async fn link_offers_acknowledge(w: &OnCallWorld, run: Uuid) -> TestResult<bool> {
    let notification: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserOnCallLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogId" = $1 AND "userId" = $2"#,
    )
    .bind(run)
    .bind(ADA)
    .fetch_one(&w.pool)
    .await?;
    let id = notification.to_string();
    let token = sign_page_link_token(SECRET, &id, Utc::now()).ok_or("no token")?;
    let page = render_acknowledge_page(&w.state(), &id, Some(&token)).await?;
    let html = String::from_utf8(to_bytes(page.into_body(), usize::MAX).await?.to_vec())?;
    Ok(html.contains("/acknowledge/") && !html.contains("Already acknowledged"))
}

/// The link and Escalate go by the same rule: what still pages Ada can be answered and escalated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_goes_on_can_still_be_answered_and_escalated() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Database", &[(&[ADA], 60), (&[BOB], 60)]).await?;
    for kind in Kind::ALL {
        let own = w.open(kind, Severity::Critical, &[policy]).await?;
        let by_hand = w.open(kind, Severity::Critical, &[]).await?;
        let run_by_hand = w
            .start_policy(kind, by_hand, policy, &signed_in(DAN))
            .await?;
        for record in [own, by_hand] {
            w.wait_for_people(kind, record, 1).await?;
            w.settle().await;
            w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
                .await?;
        }
        let own_run = w.runs(kind, own).await?[0].id;
        assert!(!link_offers_acknowledge(&w, own_run).await?, "{kind:?}");
        assert!(link_offers_acknowledge(&w, run_by_hand).await?, "{kind:?}");

        let engine = w.engine();
        let refused = engine
            .pass_on_execution(&own_run.to_string(), &ADA.to_string(), None)
            .await?;
        assert_eq!(refused.refusal, Some(PassOnRefusal::RecordAcknowledged));
        let escalated = engine
            .pass_on_execution(&run_by_hand.to_string(), &ADA.to_string(), None)
            .await?;
        assert!(escalated.passed_on, "{kind:?}: {escalated:?}");
        assert_eq!(w.wait_for_people(kind, by_hand, 1).await?, ["Bob"]);
        w.settle().await;

        // Resolved, nothing is left to escalate.
        w.move_to(kind, by_hand, State::Resolved, &signed_in(CAT))
            .await?;
        let refused = engine
            .pass_on_execution(&run_by_hand.to_string(), &BOB.to_string(), None)
            .await?;
        assert_eq!(refused.refusal, Some(PassOnRefusal::RecordAcknowledged));
    }
    Ok(())
}
