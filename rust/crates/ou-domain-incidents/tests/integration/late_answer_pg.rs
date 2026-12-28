//! Whoever answers a page after somebody else took what it is about hears whose that is, and
//! nothing says that they acknowledged it (#20885): on the call, on the page behind the link, in a
//! custom channel and in the logs. An observer escalates nothing, wherever they try (#20886).

use crate::answering_a_page_pg::{
    acknowledge, escalate_by_link, label, linked_page, open, press_on_call, Way, ASKED, THANKS,
};
use crate::on_call_world::{
    run_sql, signed_in, without_links, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB,
    CAT, DAN,
};
use crate::page_calls_pg::VICKI;
use axum::http::{Method, StatusCode};
use ou_domain_incidents::custom_channel_actions::CustomChannelActionResult;
use uuid::Uuid;

/// What a run says that ended as its incident was acknowledged another way.
const OVER_WITH_THE_INCIDENT: &str =
    "Execution completed because incident is acknowledged or resolved.";
const NOTHING_FOR_OBSERVERS: &str = "You're paged as an observer, so there is nothing to escalate.";

/// Who answered the run of `policy` about the record, which is over, and what it says.
async fn run_of(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    policy: Uuid,
) -> TestResult<(Option<Uuid>, String)> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "acknowledgedByUserId", "statusMessage"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "{}" = $1 AND "onCallDutyPolicyId" = $2 AND "status" = 'Execution Completed'"#,
        kind.triggered_by()
    )))
    .bind(record)
    .bind(policy)
    .fetch_one(&w.pool)
    .await?)
}

/// What the lines about `person` say.
async fn said_of(w: &OnCallWorld, kind: Kind, record: Uuid, person: &str) -> TestResult<String> {
    let lines = w.lines(kind, record).await?;
    let said = lines
        .into_iter()
        .filter(|line| line.person.as_deref() == Some(person))
        .map(|line| line.message);
    Ok(said.collect::<Vec<_>>().join(" "))
}

/// Has `policy` page its people about records of `kind` as observers.
async fn observed_by(w: &OnCallWorld, kind: Kind, policy: Uuid) -> TestResult {
    let severity = Severity::Critical;
    let rule = w
        .on_call_rule(kind, "Keep informed", "Right Away", severity, &[policy])
        .await?;
    let table = kind.table();
    let sql =
        format!(r#"UPDATE "{table}OnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#);
    run_sql(&w.pool, sql).await
}

/// Ada and Bob are called about the same record, and both press 1. She acknowledged it, and he
/// hears so in the language of his call, each time he presses. The log has one line that says who
/// acknowledged it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_second_to_answer_hears_who_acknowledged_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA, BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = open(&w, kind, &[policy]).await?;
        let (status, said) = press_on_call(&w, kind, record, ADA, "1", None).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(said.contains(THANKS), "{kind:?}: {said}");
        w.settle().await;

        let noun = label(kind).to_lowercase();
        let ada_did = format!(
            "Your page is answered. Ada Lovelace acknowledged this {noun} already. Good bye."
        );
        for press in ["first", "second"] {
            let (status, said) = press_on_call(&w, kind, record, BOB, "1", None).await?;
            assert_eq!(status, StatusCode::OK, "{kind:?}, {press}: {said}");
            assert!(said.contains(&ada_did), "{kind:?}, {press}: {said}");
        }
        let (_, said) = press_on_call(&w, kind, record, BOB, "1", Some(VICKI)).await?;
        assert!(
            said.contains("Ihre Alarmierung ist beantwortet. Ada Lovelace hat "),
            "{kind:?}: {said}"
        );
        w.settle().await;

        let by_ada = format!(
            "{} acknowledged by Ada Lovelace (ada@example.com)",
            label(kind)
        );
        let said = said_of(&w, kind, record, "Ada").await?;
        assert_eq!(said, by_ada, "{kind:?}");
        let said = said_of(&w, kind, record, "Bob").await?;
        assert_eq!(
            said, "Page answered by Bob Kahn (bob@example.com).",
            "{kind:?}"
        );
        let run = run_of(&w, kind, record, policy).await?;
        assert_eq!(run, (Some(ADA), by_ada), "{kind:?}");
        let acknowledged = w.moved_by(kind, record, State::Acknowledged).await?;
        assert_eq!(acknowledged, [Some(ADA)], "{kind:?}");
    }
    Ok(())
}

/// Whoever is paged about it by a policy of their own is told the same, by a custom channel's
/// button too. The run of that policy is over with the record, and stays so: who escalates a page
/// of it hears of Ada, and not of who answered after her.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_is_over_with_its_record_is_not_answered_by_who_comes_later() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let platform = w.policy("Platform", &[(&[BOB, CAT], 30)]).await?;
    let kind = Kind::Incident;
    let record = open(&w, kind, &[payments, platform]).await?;
    let (status, said) = acknowledge(&w, Way::Link, kind, record, ADA).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    w.settle().await;
    let over = (None, OVER_WITH_THE_INCIDENT.to_string());
    assert_eq!(run_of(&w, kind, record, platform).await?, over);

    let message = w.notification_of(kind, record, BOB).await?;
    let pressed = w.press_in_custom_channel(message, "acknowledge").await?;
    assert_eq!(
        (pressed.result, pressed.message.as_str()),
        (
            CustomChannelActionResult::AlreadyAcknowledged,
            "Your page is answered. Ada Lovelace acknowledged this incident already."
        )
    );
    w.settle().await;
    assert_eq!(run_of(&w, kind, record, platform).await?, over);
    let page = linked_page(&w, kind, record, BOB).await?;
    assert!(
        page.contains("was already acknowledged by Ada Lovelace"),
        "{page}"
    );

    let (status, said) = press_on_call(&w, kind, record, CAT, "2", None).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(said.contains("Ada Lovelace"), "{said}");
    assert!(!said.contains("Bob Kahn"), "{said}");
    Ok(())
}

/// A record that was resolved, or is gone, is said to be so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_answers_about_a_resolved_or_deleted_record_hears_that() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA, BOB], 30)]).await?;
    for (kind, is_deleted) in [(Kind::Incident, false), (Kind::Alert, true)] {
        let record = open(&w, kind, &[policy]).await?;
        let called = w.notification_of(kind, record, ADA).await?;
        let messaged = w.notification_of(kind, record, BOB).await?;
        let expected = if is_deleted {
            "What you were paged about was deleted."
        } else {
            "This incident is resolved already."
        };
        if is_deleted {
            // Deleted while they answer: their pages go with it a moment later.
            let table = kind.table();
            let sql =
                format!(r#"UPDATE "{table}" SET "deletedAt" = now() WHERE "_id" = '{record}'"#);
            run_sql(&w.pool, sql).await?;
        } else {
            w.move_to(kind, record, State::Resolved, &signed_in(DAN))
                .await?;
        }
        w.settle().await;

        let (status, said) = press_on_call(&w, kind, record, ADA, "1", None).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        let heard = format!("Your page is answered. {expected} Good bye.");
        assert!(said.contains(&heard), "{said}");
        let pressed = w.press_in_custom_channel(messaged, "acknowledge").await?;
        assert_eq!(pressed.result, CustomChannelActionResult::AlreadyResolved);
        assert_eq!(
            pressed.message,
            format!("Your page is answered. {expected}")
        );

        let pages: Vec<String> = sqlx::query_scalar(
            r#"SELECT page."statusMessage" FROM "UserOnCallLog" page
               JOIN "UserOnCallLogTimeline" message ON message."userNotificationLogId" = page."_id"
               WHERE message."_id" = ANY($1) ORDER BY page."statusMessage""#,
        )
        .bind(vec![called, messaged])
        .fetch_all(&w.pool)
        .await?;
        let answered = ["Ada Lovelace (ada@", "Bob Kahn (bob@"]
            .map(|who| format!("Page answered by {who}example.com)."));
        assert_eq!(pages, answered, "{kind:?}");
    }
    Ok(())
}

/// Dan has a policy page Bob about what Ada acknowledged: only Bob's own answer ends that page.
/// He hears that it is answered, and whose the record is, and so does whoever reads the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_by_hand_about_an_acknowledged_record_is_answered_and_no_more() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Database", &[(&[BOB], 30)]).await?;
    for (way, kind) in [
        (Way::Call, Kind::Incident),
        (Way::Link, Kind::AlertEpisode),
        (Way::Push, Kind::Alert),
    ] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        w.move_to(kind, record, State::Acknowledged, &signed_in(ADA))
            .await?;
        w.start_policy(kind, record, policy, &signed_in(DAN))
            .await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;

        let (status, said) = acknowledge(&w, way, kind, record, BOB).await?;
        assert_eq!(status, StatusCode::OK, "{way:?}: {said}");
        let told: &[&str] = match way {
            Way::Call => &[
                "Your page is answered. Ada Lovelace acknowledged this incident already. Good bye.",
            ],
            Way::Link => &[
                "Page answered - Checkout down",
                "Your page is answered. ",
                " was already acknowledged by Ada Lovelace ",
            ],
            Way::Push | Way::App => &["\"acknowledged\":true"],
        };
        for told in told {
            assert!(said.contains(told), "{way:?}: no {told} in {said}");
        }
        w.settle().await;

        let answered = "Page answered by Bob Kahn (bob@example.com).";
        let run = run_of(&w, kind, record, policy).await?;
        assert_eq!(run, (Some(BOB), answered.to_string()), "{way:?}");
        let said = said_of(&w, kind, record, "Bob").await?;
        assert_eq!(said, answered, "{way:?}");
        let ended = format!("On-call policy **Database** stopped paging.\n\n{answered}");
        let feed = w.feed(kind, record).await?;
        assert!(
            feed.iter().any(|entry| without_links(entry) == ended),
            "{way:?}: {feed:#?}"
        );
        let page = linked_page(&w, kind, record, BOB).await?;
        for told in [
            "Already answered - Checkout down",
            "You already answered this page ",
        ] {
            assert!(page.contains(told), "{way:?}: no {told} in {page}");
        }
        let acknowledged = w.moved_by(kind, record, State::Acknowledged).await?;
        assert_eq!(acknowledged, [Some(ADA)], "{way:?}");
    }
    Ok(())
}

/// Bob acknowledges the incident in the moment in which Ada's answer is written, before it
/// acknowledges the incident too: what was written of her is put right.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_is_overtaken_while_they_answer_did_not_acknowledge_the_record() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let acknowledged = kind.state(State::Acknowledged);
    run_sql(
        &w.pool,
        format!(
            r#"CREATE FUNCTION be_quicker() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   INSERT INTO "IncidentStateTimeline"
                       ("version", "projectId", "incidentId", "incidentStateId", "createdByUserId", "startsAt")
                   VALUES (1, NEW."projectId", NEW."triggeredByIncidentId", '{acknowledged}', '{BOB}', now());
                   UPDATE "Incident" SET "currentIncidentStateId" = '{acknowledged}'
                   WHERE "_id" = NEW."triggeredByIncidentId";
                   RETURN NEW;
               END $$;
               CREATE TRIGGER be_quicker BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog" FOR EACH ROW
               WHEN (OLD."acknowledgedByUserId" IS NULL AND NEW."acknowledgedByUserId" IS NOT NULL)
               EXECUTE FUNCTION be_quicker()"#
        ),
    )
    .await?;
    let record = open(&w, kind, &[policy]).await?;
    let (status, said) = press_on_call(&w, kind, record, ADA, "1", None).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    let heard = "Your page is answered. Bob Kahn acknowledged this incident already. Good bye.";
    assert!(said.contains(heard), "{said}");
    w.settle().await;

    let over = (None, OVER_WITH_THE_INCIDENT.to_string());
    assert_eq!(run_of(&w, kind, record, policy).await?, over);
    let said = said_of(&w, kind, record, "Ada").await?;
    assert_eq!(said, "Page answered by Ada Lovelace (ada@example.com).");
    let acknowledged = w.moved_by(kind, record, State::Acknowledged).await?;
    assert_eq!(acknowledged, [Some(BOB)]);
    Ok(())
}

/// Dan is kept informed by a policy that has a second level. 2 on his call does nothing, as any
/// key the call does not offer, and wherever else he escalates he reads why there is nothing to
/// escalate: nobody is paged, and he can still say that he has seen it. Ada responds, and
/// escalates as ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_observer_escalates_nothing_anywhere() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let informed = w
        .policy("Management", &[(&[DAN], 30), (&[CAT], 30)])
        .await?;
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for kind in [Kind::Incident, Kind::AlertEpisode] {
        observed_by(&w, kind, informed).await?;
        let record = open(&w, kind, &[policy]).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;

        let (status, said) = press_on_call(&w, kind, record, DAN, "2", None).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        for told in ["That key does nothing.", ASKED] {
            assert!(said.contains(told), "{kind:?}: no {told} in {said}");
        }
        let path = format!("/on-call-page/pass-on/{}/{record}", kind.slug());
        let offered = w.request(DAN, Method::GET, &path).await?;
        assert_eq!(offered["pages"], serde_json::json!([]), "{kind:?}");
        let (status, answer) = w.send(DAN, Method::POST, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["answers"][0]["passedOn"], false, "{answer}");
        assert_eq!(answer["answers"][0]["refusal"], "ObserverPage", "{answer}");
        assert_eq!(
            answer["answers"][0]["sentence"], NOTHING_FOR_OBSERVERS,
            "{answer}"
        );
        let (status, page) = escalate_by_link(&w, kind, record, DAN).await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        // The page is HTML, and writes an apostrophe its own way.
        let (_, told) = NOTHING_FOR_OBSERVERS.split_once('\'').ok_or("no quote")?;
        assert!(page.contains(told), "{page}");
        let message = w.notification_of(kind, record, DAN).await?;
        let pressed = w.press_in_custom_channel(message, "escalate").await?;
        assert_eq!(
            (pressed.result, pressed.message.as_str()),
            (
                CustomChannelActionResult::NotEscalated,
                NOTHING_FOR_OBSERVERS
            )
        );
        w.settle().await;
        let mut told = w.people_notified(kind, record).await?;
        told.sort();
        assert_eq!(told, ["Ada", "Dan"], "{kind:?}");

        // His page goes on, and is answered as before.
        let (status, said) = press_on_call(&w, kind, record, DAN, "1", None).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(said.contains(THANKS), "{said}");
        let said = said_of(&w, kind, record, "Dan").await?;
        assert!(said.starts_with("Seen by Dan Rather"), "{kind:?}: {said}");

        let (status, said) = press_on_call(&w, kind, record, ADA, "2", None).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(said.contains("The policy is now paging"), "{said}");
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        let mut told = w.people_notified(kind, record).await?;
        told.sort();
        assert_eq!(told, ["Bob", "Dan"], "{kind:?}");
        let pages: Vec<(String, String)> = w
            .pages(kind, record)
            .await?
            .into_iter()
            .map(|page| (page.person, page.status))
            .collect();
        assert!(
            pages
                .iter()
                .any(|(person, status)| person == "Ada" && status == "Passed On"),
            "{kind:?}: {pages:?}"
        );
    }
    Ok(())
}
