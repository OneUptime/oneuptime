//! Whoever answers their page waits for nothing that is not about it (#17533), and when their
//! answer fails half way they are told so, and pressing again does the rest (#17534). The answer
//! is told on the line that paged them, with who gave it and by what (#17067).

use crate::on_call_world::{
    run_sql, without_links, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN,
    PROJECT, SECRET,
};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use ou_domain_incidents::build_router;
use ou_domain_incidents::call_keypad::{sign_keypad_token, CallKeypadPrompt, KEYPAD_TOKEN_PARAM};
use ou_domain_incidents::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use ou_notifications::provider_webhooks::InMemoryTwilioAccounts;
use ou_notifications::twilio_requests::{
    expected_twilio_signature, TwilioCallbackChecks, TwilioSigner, TWILIO_SIGNATURE_HEADER,
};
use ou_testkit::CapturedLog;
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Where a page is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// The button on the page that the link of an email or a text opens.
    Link,
    /// The button of a push.
    Push,
    /// 1, pressed on the call.
    Call,
    /// The Dashboard and the apps.
    App,
}

impl Way {
    /// By what the record's feed says that a page was answered this way: the message, an email in
    /// each of these tests, that was answered.
    const fn told(self) -> &'static str {
        match self {
            Self::App => "",
            Self::Link | Self::Push | Self::Call => " via email",
        }
    }
}

/// Each way, for a page about a kind of record of its own.
const WAYS: [(Way, Kind); 4] = [
    (Way::Link, Kind::Incident),
    (Way::Push, Kind::Alert),
    (Way::Call, Kind::IncidentEpisode),
    (Way::App, Kind::AlertEpisode),
];

const TWILIO_ACCOUNT: &str = "AC-acme";
const TWILIO_TOKEN: &str = "twilio-auth-token";
pub(crate) const THANKS: &str = "Thank you for acknowledging. Good bye.";
/// What a call asks again after a key that does nothing.
pub(crate) const ASKED: &str = "Press a key.";

/// Opens a critical record that names `policies`, and waits until everybody it pages is told.
pub(crate) async fn open(w: &OnCallWorld, kind: Kind, policies: &[Uuid]) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, policies).await?;
    w.settle().await;
    Ok(record)
}

/// What `person` is answered, who acknowledges their page about the record.
pub(crate) async fn acknowledge(
    w: &OnCallWorld,
    way: Way,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<(StatusCode, String)> {
    let page = w.notification_of(kind, record, person).await?.to_string();
    let state = w.state();
    let request = Request::builder().method(Method::POST);
    let request = match way {
        Way::App => {
            let path = format!("/on-call-page/acknowledge/{}/{record}", kind.slug());
            let (status, answer) = w.send(person, Method::POST, &path, None).await?;
            return Ok((status, answer.to_string()));
        }
        Way::Link | Way::Push => {
            let token = sign_page_link_token(SECRET, &page, Utc::now()).ok_or("no token")?;
            let (content_type, body) = if way == Way::Push {
                let body = json!({ PAGE_LINK_TOKEN_PARAM: token }).to_string();
                ("application/json", body)
            } else {
                let body = form(&[(PAGE_LINK_TOKEN_PARAM.to_string(), token)]);
                ("application/x-www-form-urlencoded", body)
            };
            request
                .uri(format!(
                    "/user-notification-log-timeline/acknowledge/{page}"
                ))
                .header("content-type", content_type)
                .body(Body::from(body))?
        }
        Way::Call => return press_on_call(w, kind, record, person, "1", None).await,
    };
    let answer = build_router(state).oneshot(request).await?;
    let status = answer.status();
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(said.to_vec())?))
}

/// What `person` hears who presses `key` on the call of their page about the record, which speaks
/// with `voice`.
pub(crate) async fn press_on_call(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
    key: &str,
    voice: Option<&str>,
) -> TestResult<(StatusCode, String)> {
    let page = w.notification_of(kind, record, person).await?.to_string();
    let accounts = InMemoryTwilioAccounts::new();
    accounts.add_project_account(
        &PROJECT.to_string(),
        TwilioSigner {
            account_sid: TWILIO_ACCOUNT.to_string(),
            auth_token: TWILIO_TOKEN.to_string(),
        },
    );
    let state = w.state();
    let checks = TwilioCallbackChecks::in_process(Arc::new(accounts));
    state.set_twilio_checks(Arc::new(checks));
    let answers = json!({
        "1": { "sayMessage": THANKS },
        "default": { "sayMessage": "Invalid input. Good bye." },
    });
    let answers = answers.as_object().ok_or("no answers")?;
    let asked = CallKeypadPrompt {
        say_message: ASKED.to_string(),
        no_input_message: String::new(),
        timeout_in_seconds: 5,
    };
    let now = Utc::now();
    let token = sign_keypad_token(SECRET, Some(&page), answers, Some(&asked), voice, now)
        .ok_or("no token")?;
    let path = format!(
        "/user-notification-log-timeline/call/gather-input/{page}?{KEYPAD_TOKEN_PARAM}={token}"
    );
    let pressed = [("AccountSid", TWILIO_ACCOUNT), ("Digits", key)]
        .map(|(name, value)| (name.to_string(), value.to_string()));
    let url = format!("https://oneuptime.example.com{path}");
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", "oneuptime.example.com")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/x-www-form-urlencoded")
        .header(
            TWILIO_SIGNATURE_HEADER,
            expected_twilio_signature(TWILIO_TOKEN, &url, &pressed),
        )
        .body(Body::from(form(&pressed)))?;
    let answer = build_router(state).oneshot(request).await?;
    let status = answer.status();
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(said.to_vec())?))
}

/// What `person` is answered, who escalates their page about the record by the link of its email.
pub(crate) async fn escalate_by_link(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<(StatusCode, String)> {
    let page = w.notification_of(kind, record, person).await?.to_string();
    let token = sign_page_link_token(SECRET, &page, Utc::now()).ok_or("no token")?;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/user-notification-log-timeline/pass-on/{page}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form(&[(
            PAGE_LINK_TOKEN_PARAM.to_string(),
            token,
        )])))?;
    let answer = build_router(w.state()).oneshot(request).await?;
    let status = answer.status();
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(said.to_vec())?))
}

fn form(fields: &[(String, String)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

/// The page that the link of `person`'s email about the record opens.
pub(crate) async fn linked_page(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<String> {
    let page = w.notification_of(kind, record, person).await?.to_string();
    let token = sign_page_link_token(SECRET, &page, Utc::now()).ok_or("no token")?;
    let request = Request::builder()
        .uri(format!(
            "/user-notification-log-timeline/acknowledge-page/{page}?{PAGE_LINK_TOKEN_PARAM}={token}"
        ))
        .body(Body::empty())?;
    let answer = build_router(w.state()).oneshot(request).await?;
    let shown = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok(String::from_utf8(shown.to_vec())?)
}

/// Has the first `times` statements that `action` rows of `table` fail, those `when` says.
async fn fail(w: &OnCallWorld, times: u32, action: &str, table: &str, when: &str) -> TestResult {
    let sql = format!(
        r#"CREATE SEQUENCE "failures";
           CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF nextval('failures') <= {times} THEN
                   RAISE EXCEPTION 'the connection was lost';
               END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER fail BEFORE {action} ON "{table}" FOR EACH ROW
           WHEN ({when}) EXECUTE FUNCTION fail()"#
    );
    run_sql(&w.pool, sql).await
}

/// The database works again.
async fn recover(w: &OnCallWorld) -> TestResult {
    run_sql(
        &w.pool,
        r#"DROP FUNCTION fail() CASCADE; DROP SEQUENCE "failures""#.to_string(),
    )
    .await
}

/// Where each run about the record stands, and who acknowledged it.
async fn runs(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Vec<(String, Option<Uuid>)>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "status", "acknowledgedByUserId" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "{}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// Ada's page about the record is answered: her run is over, and the record is acknowledged by
/// her, once.
async fn is_answered(w: &OnCallWorld, way: Way, kind: Kind, record: Uuid) -> TestResult {
    let over = ("Execution Completed".to_string(), Some(ADA));
    assert_eq!(runs(w, kind, record).await?, [over], "{way:?}");
    let moved = w.moved_by(kind, record, State::Acknowledged).await?;
    assert_eq!(moved, [Some(ADA)], "{way:?}");
    let answered = w.lines(kind, record).await?;
    let answered = answered
        .iter()
        .filter(|line| line.status == "Successfully Acknowledged");
    assert_eq!(answered.count(), 1, "{way:?}");
    Ok(())
}

/// The notification is marked as acknowledged first. When what follows fails, the person hears of
/// an error, and the policy goes on paging: pressing again has to end it.
#[tokio::test]
async fn pressing_again_ends_a_run_that_an_answer_could_not_end() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for (way, kind) in WAYS {
        let record = open(&w, kind, &[policy]).await?;
        fail(&w, 1000, "UPDATE", "OnCallDutyPolicyExecutionLog", "true").await?;
        let (status, said) = acknowledge(&w, way, kind, record, ADA).await?;
        assert!(status.is_server_error(), "{way:?}: {status} {said}");
        recover(&w).await?;
        assert_eq!(
            runs(&w, kind, record).await?,
            [("Executing".to_string(), None)],
            "{way:?}"
        );

        for press in ["second", "third"] {
            let (status, said) = acknowledge(&w, way, kind, record, ADA).await?;
            assert_eq!(status, StatusCode::OK, "{way:?}, {press}: {said}");
            is_answered(&w, way, kind, record).await?;
        }
    }
    Ok(())
}

/// The run is over and the record could not be acknowledged: the person is told that it is still
/// open, with a link to it, and pressing again acknowledges it.
#[tokio::test]
async fn a_record_left_open_is_said_and_acknowledged_by_the_next_press() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for (way, kind) in WAYS {
        let record = open(&w, kind, &[policy]).await?;
        fail(&w, 1000, "INSERT", kind.state_timeline().0, "true").await?;
        let (status, said) = acknowledge(&w, way, kind, record, ADA).await?;
        let expected = match way {
            Way::Call => (
                StatusCode::OK,
                "<Say>Your page has ended, but this incident episode could not be acknowledged and is still open. Please acknowledge it from the dashboard. Good bye.</Say>",
            ),
            _ => (
                StatusCode::SERVICE_UNAVAILABLE,
                "could not be acknowledged and is still open. Please acknowledge it again.",
            ),
        };
        assert_eq!(status, expected.0, "{way:?}: {said}");
        assert!(said.contains(expected.1), "{way:?}: {said}");
        assert_eq!(
            runs(&w, kind, record).await?,
            [("Execution Completed".to_string(), Some(ADA))],
            "{way:?}"
        );
        let open = Some(kind.state(State::Created));
        assert_eq!(w.state_of(kind, record).await?, open, "{way:?}");
        // The answer to a press is a page like the one its link opens: with the button to press
        // again, and the link to the record.
        let mut pages = vec![linked_page(&w, kind, record, ADA).await?];
        pages.extend((way == Way::Link).then_some(said));
        for page in pages {
            for shown in ["<button type=\"submit\"", &format!("/{record}\"")] {
                assert!(page.contains(shown), "{way:?}: no {shown} in {page}");
            }
        }

        recover(&w).await?;
        for press in ["second", "third"] {
            let (status, said) = acknowledge(&w, way, kind, record, ADA).await?;
            assert_eq!(status, StatusCode::OK, "{way:?}, {press}: {said}");
            is_answered(&w, way, kind, record).await?;
        }
    }
    Ok(())
}

/// What an answer in the app left open is acknowledged by the button behind the link of the email:
/// where one way got stuck, another goes on.
#[tokio::test]
async fn what_the_app_left_open_is_acknowledged_by_the_link() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let incident = open(&w, kind, &[policy]).await?;
    fail(&w, 1000, "INSERT", kind.state_timeline().0, "true").await?;
    let (status, said) = acknowledge(&w, Way::App, kind, incident, ADA).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{said}");
    recover(&w).await?;

    let (status, said) = acknowledge(&w, Way::Link, kind, incident, ADA).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    is_answered(&w, Way::Link, kind, incident).await?;
    let page = linked_page(&w, kind, incident, ADA).await?;
    assert!(page.contains("Already acknowledged"), "{page}");
    Ok(())
}

/// A record that was acknowledged and opened again since is nobody's half answer: whoever opens
/// their old link acknowledges nothing.
#[tokio::test]
async fn an_old_link_does_not_acknowledge_what_was_opened_again() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let incident = open(&w, kind, &[policy]).await?;
    let (status, said) = acknowledge(&w, Way::Link, kind, incident, ADA).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    is_answered(&w, Way::Link, kind, incident).await?;

    let created = kind.state(State::Created);
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "IncidentStateTimeline" SET "endsAt" = now() WHERE "incidentId" = '{incident}'
                   AND "endsAt" IS NULL;
               UPDATE "Incident" SET "currentIncidentStateId" = '{created}' WHERE "_id" = '{incident}'"#
        ),
    )
    .await?;
    for way in [Way::Link, Way::Push, Way::Call, Way::App] {
        let (status, said) = acknowledge(&w, way, kind, incident, ADA).await?;
        assert_eq!(status, StatusCode::OK, "{way:?}: {said}");
        let state = w.state_of(kind, incident).await?;
        assert_eq!(state, Some(created), "{way:?}");
    }
    Ok(())
}

/// What fails for a moment is tried again before anybody is troubled: the record's
/// acknowledgement, and the clock that pages again when nothing follows it. A clock that cannot
/// be started is written to the log.
#[tokio::test]
async fn what_fails_for_a_moment_is_tried_again() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.page_again_after(policy, 30).await?;
    let kind = Kind::Incident;
    let clock = r#"NEW."acknowledgementTimeoutStartedAt" IS NOT NULL"#;
    let run_table = "OnCallDutyPolicyExecutionLog";
    for (times, action, table, when, is_started) in [
        (2, "INSERT", "IncidentStateTimeline", "true", true),
        (2, "UPDATE", run_table, clock, true),
        (1000, "UPDATE", run_table, clock, false),
    ] {
        let incident = open(&w, kind, &[policy]).await?;
        fail(&w, times, action, table, when).await?;
        let log = CapturedLog::default();
        let listening = log.listen();
        let (status, said) = acknowledge(&w, Way::Link, kind, incident, ADA).await?;
        drop(listening);
        assert_eq!(status, StatusCode::OK, "{table}: {said}");
        recover(&w).await?;
        is_answered(&w, Way::Link, kind, incident).await?;

        let (run, started): (Uuid, bool) = sqlx::query_as(
            r#"SELECT "_id", "acknowledgementTimeoutStartedAt" IS NOT NULL
               FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(started, is_started, "{table}, {times}");
        let is_told = log.lines().iter().any(|line| {
            line.starts_with("ERROR Could not start the acknowledgement timeout")
                && line.contains(&run.to_string())
        });
        assert_eq!(is_told, !is_started, "{table}, {times}: {:?}", log.lines());
    }
    Ok(())
}

/// Rows of another record's pages that cannot be read stand in for the hundreds of thousands a
/// project gathers: whatever asks for more than its own rows fails on them.
#[tokio::test]
async fn an_answer_reads_nothing_about_other_records() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30)])
        .await?;
    let informed = w.policy("Management", &[(&[DAN], 30)]).await?;
    for kind in Kind::ALL {
        let rule = w
            .on_call_rule(
                kind,
                "Keep informed",
                "Right Away",
                Severity::Critical,
                &[informed],
            )
            .await?;
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "{}OnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#,
                kind.table()
            ),
        )
        .await?;
        let other = open(&w, kind, &[policy]).await?;
        for table in [
            "OnCallDutyPolicyExecutionLog",
            "UserOnCallLog",
            "UserOnCallLogTimeline",
        ] {
            let sql = format!(
                r#"UPDATE "{table}" SET "createdAt" = 'infinity' WHERE "{}" = '{other}'"#,
                kind.triggered_by()
            );
            run_sql(&w.pool, sql).await?;
        }

        let record = open(&w, kind, &[policy]).await?;
        let about = format!("{}/{record}", kind.slug());
        // Of an episode nobody can ask who was told, only of its incidents or alerts.
        if matches!(kind, Kind::Incident | Kind::Alert) {
            let told = w
                .request(CAT, Method::GET, &format!("/who-was-told/{about}"))
                .await?;
            for name in ["Ada", "Bob", "Dan"] {
                assert!(told.to_string().contains(name), "{kind:?}: {told}");
            }
        }
        let path = format!("/on-call-page/pass-on/{about}");
        let offered = w.request(ADA, Method::GET, &path).await?;
        assert_eq!(
            offered["pages"].as_array().map(Vec::len),
            Some(1),
            "{offered}"
        );
        w.request(ADA, Method::POST, &path).await?;
        let path = format!("/on-call-page/seen/{about}");
        let offered = w.request(DAN, Method::GET, &path).await?;
        assert_eq!(
            offered["pages"].as_array().map(Vec::len),
            Some(1),
            "{offered}"
        );
        w.request(DAN, Method::POST, &path).await?;
        for way in [Way::App, Way::Link] {
            let (status, said) = acknowledge(&w, way, kind, record, BOB).await?;
            assert_eq!(status, StatusCode::OK, "{kind:?}, {way:?}: {said}");
        }
        let moved = w.moved_by(kind, record, State::Acknowledged).await?;
        assert_eq!(moved, [Some(BOB)], "{kind:?}");
    }
    Ok(())
}

/// How the lines and pages about a kind of record name it.
pub(crate) const fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "Incident",
        Kind::Alert => "Alert",
        Kind::IncidentEpisode => "Incident Episode",
        Kind::AlertEpisode => "Alert Episode",
    }
}

/// The lines of the runs about the record: the level, the person, and what became of their page.
async fn lines(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<[String; 4]>> {
    let lines = w.lines(kind, record).await?.into_iter();
    Ok(lines
        .map(|line| {
            let (level, person) = (line.level, line.person);
            [
                level.unwrap_or_default(),
                person.unwrap_or_default(),
                line.status,
                line.message,
            ]
        })
        .collect())
}

/// What became of each message about the record that went to Ada, the first sent first.
async fn messages_to_ada(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "status" FROM "UserOnCallLogTimeline"
           WHERE "{}" = $1 AND "userId" = $2 ORDER BY "createdAt""#,
        kind.triggered_by()
    )))
    .bind(record)
    .bind(ADA)
    .fetch_all(&w.pool)
    .await?)
}

/// The entries of the record's feed that begin with somebody's name and tell of their answer.
async fn answers_told(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let entries = w.feed(kind, record).await?;
    Ok(entries
        .iter()
        .map(|entry| without_links(entry))
        .filter(|entry| !entry.starts_with("On-call policy"))
        .collect())
}

/// Opens a record about which the policy emailed Ada twice, and pages Bob since.
async fn gone_on_to_bob(w: &OnCallWorld, kind: Kind, policy: Uuid) -> TestResult<Uuid> {
    let record = open(w, kind, &[policy]).await?;
    w.person_page_job(2).await?;
    w.run_job(6).await?;
    w.settle().await;
    assert_eq!(messages_to_ada(w, kind, record).await?, ["Sent", "Sent"]);
    Ok(record)
}

const BOB_IS_PAGED: [&str; 4] = ["Level 2", "Bob", "Notification Sent", "Alert Sent"];

/// The line of the level that paged Ada says that she acknowledged the page, also when the policy
/// pages the next level since. Her run says the same, and the feed by which message.
#[tokio::test]
async fn an_acknowledgement_is_told_on_the_line_that_paged_the_person() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.notify(ADA, 1).await?;
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 30)]).await?;
    for (way, kind) in WAYS {
        let record = gone_on_to_bob(&w, kind, policy).await?;
        let (status, said) = acknowledge(&w, way, kind, record, ADA).await?;
        assert_eq!(status, StatusCode::OK, "{way:?}: {said}");
        w.settle().await;

        let who = format!(
            "{} acknowledged by Ada Lovelace (ada@example.com)",
            label(kind)
        );
        let answered = ["Level 1", "Ada", "Successfully Acknowledged", &who];
        assert_eq!(
            lines(&w, kind, record).await?,
            [answered, BOB_IS_PAGED],
            "{way:?}"
        );
        let runs = w.runs(kind, record).await?;
        assert_eq!(runs[0].message, who, "{way:?}");
        // Only the message she answered is acknowledged.
        let first = if way == Way::App {
            "Sent"
        } else {
            "Acknowledged"
        };
        assert_eq!(
            messages_to_ada(&w, kind, record).await?,
            [first, "Sent"],
            "{way:?}"
        );
        assert_eq!(
            answers_told(&w, kind, record).await?,
            [format!(
                "**Ada Lovelace** acknowledged the page from on-call policy **Payments** at **Level 1 of 2**{}.",
                way.told()
            )],
            "{way:?}"
        );
    }
    Ok(())
}

/// The same when she escalates it. Her other message can still be answered.
#[tokio::test]
async fn an_escalation_is_told_on_the_line_that_paged_the_person() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.notify(ADA, 1).await?;
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 30)]).await?;
    for (way, kind) in [(Way::Link, Kind::Incident), (Way::App, Kind::AlertEpisode)] {
        let record = gone_on_to_bob(&w, kind, policy).await?;
        if way == Way::App {
            let path = format!("/on-call-page/pass-on/{}/{record}", kind.slug());
            w.request(ADA, Method::POST, &path).await?;
        } else {
            let (status, said) = escalate_by_link(&w, kind, record, ADA).await?;
            assert_eq!(status, StatusCode::OK, "{said}");
        }
        w.settle().await;

        let escalated = [
            "Level 1",
            "Ada",
            "Passed On",
            "Escalated: could not take this page.",
        ];
        assert_eq!(
            lines(&w, kind, record).await?,
            [escalated, BOB_IS_PAGED],
            "{way:?}"
        );
        let first = if way == Way::App { "Sent" } else { "Passed On" };
        assert_eq!(
            messages_to_ada(&w, kind, record).await?,
            [first, "Sent"],
            "{way:?}"
        );
        assert_eq!(
            answers_told(&w, kind, record).await?,
            [format!(
                "**Ada Lovelace** escalated the page from on-call policy **Payments** at **Level 1 of 2**{}.",
                way.told()
            )],
            "{way:?}"
        );
    }
    Ok(())
}

/// An observer who has seen the page is named the same way, and acknowledges nothing.
#[tokio::test]
async fn an_observer_who_has_seen_the_page_is_told_on_its_line() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let informed = w
        .policy("Management", &[(&[DAN], 30), (&[CAT], 30)])
        .await?;
    for (way, kind) in WAYS {
        let rule = w
            .on_call_rule(
                kind,
                "Keep informed",
                "Right Away",
                Severity::Critical,
                &[informed],
            )
            .await?;
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "{}OnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#,
                kind.table()
            ),
        )
        .await?;
        let record = open(&w, kind, &[]).await?;
        if way == Way::App {
            let path = format!("/on-call-page/seen/{}/{record}", kind.slug());
            w.request(DAN, Method::POST, &path).await?;
        } else {
            let (status, said) = acknowledge(&w, way, kind, record, DAN).await?;
            assert_eq!(status, StatusCode::OK, "{way:?}: {said}");
        }
        w.settle().await;

        let who = format!(
            "Seen by Dan Rather (dan@example.com), paged as an observer. The {} is not acknowledged by this.",
            label(kind).to_lowercase()
        );
        let seen = ["Level 1", "Dan", "Successfully Acknowledged", &who];
        assert_eq!(lines(&w, kind, record).await?, [seen], "{way:?}");
        assert_eq!(w.runs(kind, record).await?[0].message, who, "{way:?}");
        assert_eq!(
            answers_told(&w, kind, record).await?,
            [format!(
                "**Dan Rather** has seen the page from on-call policy **Management** at **Level 1 of 2**{}, as an observer.",
                way.told()
            )],
            "{way:?}"
        );
        let open = Some(kind.state(State::Created));
        assert_eq!(w.state_of(kind, record).await?, open, "{way:?}");
    }
    Ok(())
}
