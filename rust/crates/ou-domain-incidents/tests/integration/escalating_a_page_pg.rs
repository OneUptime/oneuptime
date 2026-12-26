//! Whoever cannot take a page escalates it, from the link of its email, the Dashboard or the
//! apps. Each place says what that would do before the button is pressed, and what it did after
//! (#17007, #17062).

use crate::on_call_world::{
    signed_in, without_links, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN,
    PROJECT, SECRET,
};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::build_router;
use ou_domain_incidents::custom_channel_actions::CustomChannelActionResult;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, DirectPageWorkflow,
};
use ou_domain_incidents::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use serde_json::{json, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

const NOBODY_LEFT: &str =
    "Nobody else is left to page, so paging stopped. Somebody needs to take it.";

/// Where a page is escalated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The Dashboard and the apps, which ask the API.
    Api,
    /// The page that the link of its email opens.
    Link,
    /// The link of its message in a custom channel, which asks nothing before.
    CustomChannel,
}

/// What escalating her page comes to for Ada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    /// Cat's level is next.
    NextLevel,
    /// Bob, whom her level names too, is still paged.
    BobStillPaged,
    /// Hers is the last level.
    LastLevel,
    /// Hers is the last level, after Bob's, and the policy starts again.
    StartsAgain,
    /// The policy pages Cat's level already.
    MovedOn,
    /// A workflow paged Bob and her.
    PagedWithBob,
    /// A workflow paged her alone.
    PagedAlone,
}

impl Case {
    const ALL: [Self; 7] = [
        Self::NextLevel,
        Self::BobStillPaged,
        Self::LastLevel,
        Self::StartsAgain,
        Self::MovedOn,
        Self::PagedWithBob,
        Self::PagedAlone,
    ];

    /// Has Ada paged about a new record.
    async fn page(self, w: &OnCallWorld, kind: Kind) -> TestResult<Uuid> {
        let levels: &[(&[Uuid], i64)] = match self {
            Self::NextLevel => &[(&[ADA], 30), (&[CAT], 30)],
            Self::BobStillPaged => &[(&[ADA, BOB], 30), (&[CAT], 30)],
            Self::LastLevel => &[(&[ADA], 30)],
            Self::StartsAgain => &[(&[BOB], 1), (&[ADA], 30)],
            Self::MovedOn => &[(&[ADA], 1), (&[CAT], 30)],
            Self::PagedWithBob => return page_directly(w, kind, &[ADA, BOB]).await,
            Self::PagedAlone => return page_directly(w, kind, &[ADA]).await,
        };
        let policy = w.policy("Primary", levels).await?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicy" SET "repeatPolicyIfNoOneAcknowledges" = $2,
                   "repeatPolicyIfNoOneAcknowledgesNoOfTimes" = 3 WHERE "_id" = $1"#,
        )
        .bind(policy)
        .bind(self == Self::StartsAgain)
        .execute(&w.pool)
        .await?;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, levels[0].0.len()).await?;
        if matches!(self, Self::StartsAgain | Self::MovedOn) {
            w.run_job(2).await?;
        }
        w.settle().await;
        Ok(record)
    }

    /// The sentences that say so, before the button is pressed and after.
    const fn said(self) -> (&'static str, &'static str) {
        match self {
            Self::NextLevel => (
                "This will immediately page Level 2 of 2, without waiting.",
                "The policy is now paging Level 2 of 2: Cat Stevens.",
            ),
            Self::BobStillPaged => (
                "Bob Kahn is still being paged. If nobody acknowledges by {time}, the policy pages Level 2 of 2 next.",
                "Bob Kahn is still being paged. If nobody acknowledges by {time}, the policy pages Level 2 of 2 next.",
            ),
            Self::LastLevel => (
                "Nobody else is left to page: paging stops, and somebody needs to take it.",
                NOBODY_LEFT,
            ),
            Self::StartsAgain => (
                "There is no level after yours, so this will immediately page Level 1 of 2 again, without waiting.",
                "There was no level after yours, so the policy started over and is paging Level 1 of 2 again.",
            ),
            Self::MovedOn => (
                "The policy has moved on already and is paging Level 2 of 2 now.",
                "The policy has moved on already and is paging Level 2 of 2 now.",
            ),
            Self::PagedWithBob => (
                "Bob Kahn is still being paged.",
                "Bob Kahn is still being paged.",
            ),
            Self::PagedAlone => (
                "Nobody else is being paged: paging stops, and somebody needs to take it.",
                NOBODY_LEFT,
            ),
        }
    }
}

/// Has a workflow page `people` about a new record.
async fn page_directly(w: &OnCallWorld, kind: Kind, people: &[Uuid]) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, &[]).await?;
    let id = record.to_string();
    w.engine()
        .start_direct_page(DirectPageRequest {
            project_id: PROJECT.to_string(),
            about: match kind {
                Kind::Alert => DirectPageAbout::Alert { id },
                _ => DirectPageAbout::Incident { id },
            },
            title: "Checkout down".to_string(),
            targets: DirectPageTargets {
                user_ids: people.iter().map(Uuid::to_string).collect(),
                ..DirectPageTargets::default()
            },
            asked: DirectPageAsk::default(),
            workflow: Some(DirectPageWorkflow {
                id: Uuid::new_v4().to_string(),
                name: "Escalate outages".to_string(),
            }),
            is_observer_page: false,
        })
        .await?;
    w.wait_for_people(kind, record, people.len()).await?;
    w.settle().await;
    Ok(record)
}

fn route(kind: Kind, record: Uuid) -> String {
    format!("/on-call-page/pass-on/{}/{record}", kind.slug())
}

/// The first of the API's `answers`: its sentence, and that it lists people even when nobody is
/// on the list.
fn sentence_of(answers: &Value, result: &str) -> String {
    let answer = &answers[0];
    for list in ["pagedNames", "stillPagedNames"] {
        assert!(answer[result][list].is_array(), "{answers}");
    }
    answer["sentence"]
        .as_str()
        .unwrap_or_default()
        .replace('\u{a0}', " ")
}

/// The page a link of a notification opens, or its button answers.
async fn read_page(w: &OnCallWorld, request: Request<Body>) -> TestResult<String> {
    let answer = build_router(w.state()).oneshot(request).await?;
    let status = answer.status();
    let page = to_bytes(answer.into_body(), usize::MAX).await?;
    let page = String::from_utf8_lossy(&page).replace('\u{a0}', " ");
    assert_eq!(status, StatusCode::OK, "{page}");
    Ok(page)
}

/// The first notification that went to `person` about the record, and the token of its links.
async fn notified(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<(Uuid, String)> {
    let notification = w.notification_of(kind, record, person).await?;
    let token = sign_page_link_token(SECRET, &notification.to_string(), Utc::now());
    Ok((notification, token.ok_or("no token")?))
}

/// What the places that ask `person` whether to escalate their page say of it. Asking escalates
/// nothing.
async fn questions(
    w: &OnCallWorld,
    way: Way,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<Vec<String>> {
    match way {
        Way::Api => {
            let answer = w.request(person, Method::GET, &route(kind, record)).await?;
            return Ok(vec![sentence_of(&answer["pages"], "preview")]);
        }
        Way::CustomChannel => return Ok(Vec::new()),
        Way::Link => {}
    }
    let (notification, token) = notified(w, kind, record, person).await?;
    let mut pages = Vec::new();
    for page in ["pass-on-page", "acknowledge-page"] {
        let request = Request::get(format!(
            "/user-notification-log-timeline/{page}/{notification}?{PAGE_LINK_TOKEN_PARAM}={token}"
        ));
        pages.push(read_page(w, request.body(Body::empty())?).await?);
    }
    Ok(pages)
}

/// `person` escalates their page, and reads what came of it.
async fn escalate(
    w: &OnCallWorld,
    way: Way,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<String> {
    if way == Way::Api {
        let answer = w
            .request(person, Method::POST, &route(kind, record))
            .await?;
        return Ok(sentence_of(&answer["answers"], "result"));
    }
    let (notification, token) = notified(w, kind, record, person).await?;
    if way == Way::CustomChannel {
        let answer = w.press_in_custom_channel(notification, "escalate").await?;
        assert_eq!(answer.result, CustomChannelActionResult::Escalated);
        return Ok(answer.message.replace('\u{a0}', " "));
    }
    let request = Request::post(format!(
        "/user-notification-log-timeline/pass-on/{notification}"
    ))
    .header("content-type", "application/x-www-form-urlencoded")
    .body(Body::from(format!("{PAGE_LINK_TOKEN_PARAM}={token}")))?;
    read_page(w, request).await
}

/// When the policy leaves the level it pages, on a clock in Tokyo and as `written` has it. Empty
/// without a policy.
async fn level_ends_at(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    written: &str,
) -> TestResult<String> {
    let level_paged_at: Option<DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "lastEscalationRuleExecutedAt" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "{}" = $1"#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?;
    let tokyo: ou_tz::Tz = "Asia/Tokyo".parse().map_err(|_| "no time zone")?;
    Ok(level_paged_at.map_or_else(String::new, |at| {
        let ends_at = (at + Duration::minutes(30)).with_timezone(&tokyo);
        ends_at.format(written).to_string()
    }))
}

/// Whom the notifications about the record went to that nobody escalated, by name.
async fn told(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let mut people = w.people_notified(kind, record).await?;
    people.sort();
    Ok(people)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_place_says_what_escalating_would_do_and_then_what_it_did() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    sqlx::query(r#"UPDATE "User" SET "timezone" = 'Asia/Tokyo' WHERE "_id" = $1"#)
        .bind(ADA)
        .execute(&w.pool)
        .await?;
    let kinds = Kind::ALL.into_iter().cycle();
    for ((case, way), kind) in Case::ALL
        .into_iter()
        .flat_map(|case| [(case, Way::Api), (case, Way::Link)])
        .zip(kinds)
    {
        // People are paged without a policy about an incident or an alert only.
        let is_paged_directly = matches!(case, Case::PagedWithBob | Case::PagedAlone);
        let kind = match kind {
            Kind::IncidentEpisode if is_paged_directly => Kind::Incident,
            Kind::AlertEpisode if is_paged_directly => Kind::Alert,
            kind => kind,
        };
        let record = case.page(&w, kind).await?;
        // On Ada's clock.
        let time = level_ends_at(&w, kind, record, "%-I:%M %p JST").await?;
        let is_said = |text: &str, sentence: &str| match sentence.split_once("{time}") {
            // With its day before it when that is not today.
            Some((before, after)) => {
                text.contains(before) && text.contains(&format!("{time}{after}"))
            }
            None => text.contains(sentence),
        };
        let (before, after) = case.said();
        for question in questions(&w, way, kind, record, ADA).await? {
            assert!(
                is_said(&question, before),
                "{case:?}, {way:?}, before: {question}"
            );
            assert!(
                before == after || !is_said(&question, after),
                "{case:?}, {way:?}, before: {question}"
            );
        }
        let lines = w.lines(kind, record).await?;
        assert!(
            lines.iter().all(|line| line.status != "Passed On"),
            "asking escalates nothing: {lines:?}"
        );
        let answer = escalate(&w, way, kind, record, ADA).await?;
        assert!(
            is_said(&answer, after),
            "{case:?}, {way:?}, after: {answer}"
        );
        w.settle().await;
    }
    Ok(())
}

/// When the policy goes on is told on the clock its reader chose, wherever they read it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn when_the_policy_goes_on_is_told_on_the_clock_its_reader_chose() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::Incident;
    for (clock, written) in [("24-hour", "%H:%M JST"), ("12-hour", "%-I:%M %p JST")] {
        sqlx::query(
            r#"UPDATE "User" SET "timezone" = 'Asia/Tokyo', "clockFormat" = $2 WHERE "_id" = $1"#,
        )
        .bind(ADA)
        .bind(clock)
        .execute(&w.pool)
        .await?;
        for way in [Way::Api, Way::Link, Way::CustomChannel] {
            let record = Case::BobStillPaged.page(&w, kind).await?;
            let time = level_ends_at(&w, kind, record, written).await?;
            // With its day before it when that is not today.
            let goes_on = format!(" {time}, the policy pages Level 2 of 2 next.");
            let mut said = questions(&w, way, kind, record, ADA).await?;
            said.push(escalate(&w, way, kind, record, ADA).await?);
            for said in said {
                assert!(said.contains(&goes_on), "{clock}, {way:?}: {said}");
            }
            w.settle().await;
        }
    }
    Ok(())
}

/// The run ended because everybody it paged escalated it, which the record's feed says once.
async fn everybody_escalated_it(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "Execution Completed", "{runs:?}");
    assert_eq!(
        runs[0].message,
        "Execution completed: everybody it paged escalated it."
    );
    let stopped: Vec<String> = w
        .feed(kind, record)
        .await?
        .iter()
        .map(|entry| without_links(entry))
        .filter(|entry| entry.contains("stopped paging"))
        .collect();
    assert_eq!(
        stopped,
        ["Workflow **Escalate outages** stopped paging: everybody it paged escalated it, and nobody was left to page."]
    );
    Ok(())
}

/// No policy is behind a page that was sent to people directly: it ends with the last of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_sent_to_people_directly_ends_once_everybody_escalated_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, way) in [(Kind::Incident, Way::Api), (Kind::Alert, Way::Link)] {
        let record = page_directly(&w, kind, &[ADA, BOB]).await?;
        let said = escalate(&w, way, kind, record, ADA).await?;
        assert!(said.contains("Bob Kahn is still being paged."), "{said}");
        assert_eq!(w.runs(kind, record).await?[0].status, "Executing");
        let said = escalate(&w, way, kind, record, BOB).await?;
        assert!(said.contains(NOBODY_LEFT), "{said}");
        everybody_escalated_it(&w, kind, record).await?;
    }
    // Two who escalate at the same moment end it once.
    let kind = Kind::Incident;
    for _ in 0..6 {
        let record = page_directly(&w, kind, &[ADA, BOB]).await?;
        let (ada, bob) = tokio::join!(
            escalate(&w, Way::Api, kind, record, ADA),
            escalate(&w, Way::Api, kind, record, BOB)
        );
        let said = [ada?, bob?];
        assert!(said.iter().any(|said| said == NOBODY_LEFT), "{said:?}");
        everybody_escalated_it(&w, kind, record).await?;
    }
    Ok(())
}

/// Two people of a level who escalate at the same moment leave nobody on it: the policy pages the
/// next level at once, and once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_everybody_escalates_at_the_same_moment_is_left_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Primary", &[(&[ADA, BOB], 30), (&[CAT], 30)])
        .await?;
    let kind = Kind::Incident;
    for _ in 0..6 {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        let (ada, bob) = tokio::join!(
            escalate(&w, Way::Api, kind, record, ADA),
            escalate(&w, Way::Api, kind, record, BOB)
        );
        let said = [ada?, bob?];
        let paged_cat = "The policy is now paging Level 2 of 2: Cat Stevens.";
        assert!(said.iter().any(|said| said == paged_cat), "{said:?}");
        w.settle().await;
        assert_eq!(told(&w, kind, record).await?, ["Cat"]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_escalates_what_somebody_acknowledged_reads_who_did() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Primary", &[(&[ADA, BOB], 30), (&[CAT], 30)])
        .await?;
    for kind in Kind::ALL {
        // Dan acknowledges it on its page in the Dashboard; nobody paged him.
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 2).await?;
        w.settle().await;
        w.move_to(kind, record, State::Acknowledged, &signed_in(DAN))
            .await?;
        let answer = w.request(ADA, Method::POST, &route(kind, record)).await?;
        assert_eq!(
            answer["answers"],
            json!([{
                "executionLogId": w.runs(kind, record).await?[0].id,
                "passedOn": false,
                "refusal": "RecordAcknowledged",
                "acknowledgedByName": "Dan Rather",
                "sentence": "It was already acknowledged by Dan Rather, so there is nothing to escalate.",
            }]),
            "{kind:?}"
        );
        let page = escalate(&w, Way::Link, kind, record, ADA).await?;
        let (_, sentence) = page
            .split_once(" was already acknowledged by Dan Rather at ")
            .ok_or_else(|| format!("{kind:?}: {page}"))?;
        let (time, _) = sentence
            .split_once(", so there is nothing to escalate.")
            .ok_or_else(|| format!("{kind:?}: {page}"))?;
        assert!(time.ends_with(" UTC"), "{kind:?}: {time}");
        w.settle().await;
        assert_eq!(told(&w, kind, record).await?, ["Ada", "Bob"], "{kind:?}");
    }
    Ok(())
}

/// Nobody finds another level paged than the one they picked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_picked_that_cannot_be_read_escalates_nothing() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Primary", &[(&[ADA], 30), (&[BOB], 30), (&[CAT], 30)])
        .await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    let run = w.runs(kind, record).await?[0].id.to_string();
    let path = route(kind, record);
    for picked in [
        json!("x"),
        json!(["x"]),
        json!({ "x": "y" }),
        json!({ run.as_str(): "y" }),
        json!({ run.as_str(): 3 }),
        json!({ run.as_str(): null }),
    ] {
        let body = json!({ "escalateTo": picked });
        let (status, answer) = w.send(ADA, Method::POST, &path, Some(&body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["message"],
            "escalateTo must map each page's execution log id to the escalation rule id of the level to page.",
            "{body}"
        );
    }
    let lines = w.lines(kind, record).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");

    let last: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule"
           WHERE "onCallDutyPolicyId" = $1 AND "order" = 3"#,
    )
    .bind(policy)
    .fetch_one(&w.pool)
    .await?;
    let body = json!({ "escalateTo": { run.as_str(): last } });
    let (status, answer) = w.send(ADA, Method::POST, &path, Some(&body)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        sentence_of(&answer["answers"], "result"),
        "The policy is now paging Level 3 of 3: Cat Stevens."
    );
    w.settle().await;
    assert_eq!(told(&w, kind, record).await?, ["Cat"]);
    Ok(())
}
