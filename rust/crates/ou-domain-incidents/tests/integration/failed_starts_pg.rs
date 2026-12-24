//! A person's page whose start fails (#17431): PostgreSQL restarts, or no connection is free. The
//! page stays open and its level goes on waiting for the person; the job that runs every minute
//! sends what did not go out, once.

use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets,
};
use ou_domain_incidents::on_their_way;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What the start of a page reads and writes, besides its record, before anything of it goes
/// out. The person's language is not among it: a page goes out in English when it cannot be read.
const OF_A_START: [&str; 15] = [
    "UserOnCallLog",
    "GlobalConfig",
    "Project",
    "UserPush",
    "UserEmail",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserWebhook",
    "UserNotificationRule",
    "UserOnCallLogTimeline",
];

/// Connections to the database of `pool` that look for a table in a schema of the test's first
/// ([`hide`]).
pub(crate) fn looking_away_first(pool: &PgPool) -> PgPool {
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .options([("search_path", "away,public")])
        // A statement prepared before would go on finding the table that was there.
        .statement_cache_capacity(0);
    PgPoolOptions::new()
        .max_connections(5)
        .connect_lazy_with(options)
}

/// A server whose pagers have such connections.
pub(crate) async fn world() -> TestResult<Option<OnCallWorld>> {
    let world = OnCallWorld::with_pagers_pool(looking_away_first).await?;
    if let Some(w) = &world {
        run_sql(w, "CREATE SCHEMA away").await?;
    }
    Ok(world)
}

pub(crate) async fn run_sql(w: &OnCallWorld, sql: &str) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// Has every statement of such connections that names a column of `table` fail, until [`show`].
pub(crate) async fn hide(w: &OnCallWorld, table: &str) -> TestResult {
    run_sql(w, &format!(r#"CREATE TABLE away."{table}" ()"#)).await
}

pub(crate) async fn show(w: &OnCallWorld, table: &str) -> TestResult {
    run_sql(w, &format!(r#"DROP TABLE away."{table}""#)).await
}

/// Opens a critical record that names `policy`, and waits until its first level paged whom it
/// names, and until each of those pages has started or failed to.
pub(crate) async fn open(w: &OnCallWorld, kind: Kind, policy: Uuid) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    on_their_way::finish().await;
    Ok(record)
}

/// Where each page about the record stands, and what it says.
async fn pages(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "status", COALESCE("statusMessage", '') FROM "UserOnCallLog"
           WHERE "{}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// Whom each line of the record's runs names, and where it stands.
async fn lines(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<(String, String)>> {
    Ok(w.lines(kind, record)
        .await?
        .into_iter()
        .map(|line| (line.person.unwrap_or_default(), line.status))
        .collect())
}

fn line(person: &str, status: &str) -> (String, String) {
    (person.to_string(), status.to_string())
}

/// Nobody was notified yet, and the record's run is paging Ada.
async fn is_paging_ada(w: &OnCallWorld, kind: Kind, record: Uuid, what: &str) -> TestResult {
    let nobody: [&str; 0] = [];
    assert_eq!(w.people_notified(kind, record).await?, nobody, "{what}");
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 1, "{what}: {runs:?}");
    assert_eq!(runs[0].status, "Executing", "{what}: {runs:?}");
    assert_eq!(
        lines(w, kind, record).await?,
        [line("Ada", "Executing")],
        "{what}"
    );
    Ok(())
}

/// Whatever fails as her page starts, Ada gets it once, a minute later, and nobody of the next
/// level is paged for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_whose_start_fails_goes_out_with_the_next_job() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let steps = OF_A_START
        .map(|table| (Kind::Incident, table))
        .into_iter()
        .chain(Kind::ALL.map(|kind| (kind, kind.table())));
    for (kind, table) in steps {
        hide(&w, table).await?;
        let record = open(&w, kind, policy).await?;
        is_paging_ada(&w, kind, record, table).await?;
        show(&w, table).await?;

        for minutes in [1, 2] {
            w.person_page_job(minutes).await?;
            assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{table}");
        }
        assert_eq!(
            pages(&w, kind, record).await?,
            [line("Completed", "All notification rules executed.")],
            "{table}"
        );
        assert_eq!(
            lines(&w, kind, record).await?,
            [line("Ada", "Notification Sent")],
            "{table}"
        );
    }
    Ok(())
}

/// The level waits for Ada meanwhile, whether she is alone on call or somebody follows her: the
/// run neither ends as one that reached nobody nor moves on before its time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_waits_for_somebody_whose_page_starts_later() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let alone = w.policy("Alone", &[(&[ADA], 5)]).await?;
    let followed = w.policy("Followed", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for (policy, paged) in [(alone, vec!["Ada"]), (followed, vec!["Ada", "Bob"])] {
        hide(&w, "UserEmail").await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        w.run_job(1).await?;
        is_paging_ada(&w, Kind::Incident, incident, "after a minute").await?;
        show(&w, "UserEmail").await?;

        w.person_page_job(1).await?;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
        w.run_job(6).await?;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, paged);
    }
    Ok(())
}

/// A second email address of `person`, `second-<name>`, that is told of critical incidents at
/// once and ten minutes later.
async fn second_email(w: &OnCallWorld, person: Uuid, name: &str) -> TestResult<Uuid> {
    let email = Uuid::new_v4();
    let severity = Kind::Incident.severity(Severity::Critical);
    let mut sql = format!(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES ('{email}', 1, '{PROJECT}', '{person}', 'second-{name}@oncall.example.com', '123456', true);"#
    );
    for minutes in [0, 10] {
        sql.push_str(&format!(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut")
               VALUES (1, '{PROJECT}', '{person}', 'When incident on-call policy is executed',
                   '{severity}', '{email}', {minutes}, false);"#
        ));
    }
    run_sql(w, &sql).await?;
    Ok(email)
}

/// Two of Ada's notifications are due at once, and the second cannot be written: the first is
/// not sent again, the second is sent a minute later, and so are her later ones on their time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_went_out_is_not_sent_again_and_what_did_not_is() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let second = second_email(&w, ADA, "ada").await?;
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    run_sql(
        &w,
        &format!(
            r#"CREATE FUNCTION away.refuse() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$;
               CREATE TRIGGER refuse BEFORE INSERT ON "UserOnCallLogTimeline" FOR EACH ROW
               WHEN (NEW."userEmailId" = '{second}') EXECUTE FUNCTION away.refuse()"#
        ),
    )
    .await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    assert_eq!(w.mail.people(), ["ada"]);
    let page = pages(&w, Kind::Incident, incident).await?;
    assert_eq!(page[0].0, "Executing", "{page:?}");
    assert_eq!(
        lines(&w, Kind::Incident, incident).await?,
        [line("Ada", "Notification Sent")]
    );

    run_sql(&w, r#"DROP TRIGGER refuse ON "UserOnCallLogTimeline""#).await?;
    for minutes in [1, 9] {
        w.person_page_job(minutes).await?;
        assert_eq!(w.mail.people(), ["ada", "second-ada"], "{minutes}");
    }
    for minutes in [11, 12] {
        w.person_page_job(minutes).await?;
        assert_eq!(
            w.mail.people(),
            ["ada", "second-ada", "second-ada"],
            "{minutes}"
        );
    }
    let page = pages(&w, Kind::Incident, incident).await?;
    assert_eq!(page[0].0, "Completed", "{page:?}");
    Ok(())
}

/// The rules that come later run on their time after a start that failed: also those of
/// somebody who has no others, whose page has nothing to send as it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_rules_run_after_a_start_that_failed() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    run_sql(
        &w,
        &format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{CAT}'"#),
    )
    .await?;
    for person in [ADA, CAT] {
        w.notify(person, 10).await?;
    }
    let policy = w.policy("Payments", &[(&[ADA, CAT], 30)]).await?;
    for table in ["UserEmail", "OnCallDutyPolicyExecutionLogTimeline"] {
        hide(&w, table).await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        show(&w, table).await?;
        for (minutes, notified) in [
            (1, vec!["Ada"]),
            (2, vec!["Ada"]),
            (9, vec!["Ada"]),
            (11, vec!["Ada", "Ada", "Cat"]),
            (12, vec!["Ada", "Ada", "Cat"]),
        ] {
            w.person_page_job(minutes).await?;
            let mut people = w.people_notified(Kind::Incident, incident).await?;
            people.sort_unstable();
            assert_eq!(people, notified, "{table}, {minutes}");
        }
        for page in pages(&w, Kind::Incident, incident).await? {
            assert_eq!(page.0, "Completed", "{table}: {page:?}");
        }
    }
    Ok(())
}

/// A page that went out and could not note it is not sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_could_not_note_that_it_went_out_is_not_sent_again() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    hide(&w, "OnCallDutyPolicyExecutionLogTimeline").await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    show(&w, "OnCallDutyPolicyExecutionLogTimeline").await?;

    for minutes in [1, 2] {
        w.person_page_job(minutes).await?;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    }
    assert_eq!(
        pages(&w, Kind::Incident, incident).await?,
        [line("Completed", "All notification rules executed.")]
    );
    assert_eq!(
        lines(&w, Kind::Incident, incident).await?,
        [line("Ada", "Notification Sent")]
    );
    Ok(())
}

/// Somebody without a rule for the record is reached through their methods, also when that
/// failed at first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_without_a_rule_is_paged_once_after_a_start_that_failed() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    run_sql(
        &w,
        &format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{DAN}'"#),
    )
    .await?;
    let policy = w.policy("Payments", &[(&[DAN], 30)]).await?;
    hide(&w, "WorkspaceProjectAuthToken").await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    let nobody: [&str; 0] = [];
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, nobody);
    show(&w, "WorkspaceProjectAuthToken").await?;

    for minutes in [1, 2] {
        w.person_page_job(minutes).await?;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Dan"]);
    }
    Ok(())
}

/// A page that fails each time is tried ten times in about half an hour. Then it ends, and it
/// and the run's line say what the last try failed with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_keeps_failing_ends_in_error_after_ten_tries() -> TestResult {
    let mut w = ou_testkit::or_skip!(world().await?);
    w.live = Arc::clone(&w.pager);
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    hide(&w, "UserEmail").await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    let mut ended = None;
    for minute in 1..=60 {
        w.person_page_job(minute).await?;
        let page = pages(&w, Kind::Incident, incident).await?.remove(0);
        if page.0 != "Executing" {
            ended = Some((minute, page));
            break;
        }
        is_paging_ada(&w, Kind::Incident, incident, "meanwhile").await?;
    }
    let (minute, (status, message)) = ended.ok_or("the page never ended")?;
    assert_eq!((minute, status.as_str()), (38, "Error"));
    assert!(
        message.starts_with("OneUptime tried 10 times in 37 minutes to send this page's notifications, and every try failed, so it stopped. The last try failed with: error returned from database: column "),
        "{message}"
    );
    assert!(message.contains(" does not exist"), "{message}");
    assert!(
        message.ends_with(". If the incident still needs this person, page them again."),
        "{message}"
    );
    let on_the_run = w.lines(Kind::Incident, incident).await?;
    assert_eq!(on_the_run.len(), 1, "{on_the_run:?}");
    assert_eq!(
        (on_the_run[0].status.as_str(), &on_the_run[0].message),
        ("Error", &message)
    );

    // It is over: nobody is paged when the database answers again.
    show(&w, "UserEmail").await?;
    w.person_page_job(59).await?;
    let nobody: [&str; 0] = [];
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, nobody);
    Ok(())
}

/// Pages `person` about the record directly, without a policy. Whoever does hears that the page is
/// on its way.
pub(crate) async fn page_directly(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult {
    let id = record.to_string();
    let page = w
        .engine()
        .start_direct_page(DirectPageRequest {
            project_id: PROJECT.to_string(),
            about: if kind == Kind::Incident {
                DirectPageAbout::Incident { id }
            } else {
                DirectPageAbout::Alert { id }
            },
            title: "Checkout down".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![person.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await?;
    assert_eq!(page.outcome.paged.len(), 1, "{page:?}");
    assert!(page.outcome.not_paged.is_empty(), "{page:?}");
    Ok(())
}

/// The same holds for a page sent to somebody directly: whoever sent it hears that it is on its
/// way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_page_whose_start_fails_goes_out_with_the_next_job() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    hide(&w, "UserEmail").await?;
    page_directly(&w, Kind::Incident, incident, ADA).await?;
    is_paging_ada(&w, Kind::Incident, incident, "a direct page").await?;
    show(&w, "UserEmail").await?;

    for minutes in [1, 2] {
        w.person_page_job(minutes).await?;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    }
    assert_eq!(
        lines(&w, Kind::Incident, incident).await?,
        [line("Ada", "Notification Sent")]
    );
    Ok(())
}

/// And for a page again: whoever acknowledged the incident and did not resolve it is paged a
/// second time, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_again_whose_start_fails_goes_out_with_the_next_job() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.page_again_after(policy, 10).await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    w.move_to(
        Kind::Incident,
        incident,
        State::Acknowledged,
        &signed_in(ADA),
    )
    .await?;
    w.settle().await;

    hide(&w, "UserEmail").await?;
    let report = w.page_again_job(11).await?;
    assert_eq!(report.paged_again, 1, "{report:?}");
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    let runs = w.runs(Kind::Incident, incident).await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].status, "Executing", "{runs:?}");
    show(&w, "UserEmail").await?;

    for minutes in [12, 13] {
        w.person_page_job(minutes).await?;
        assert_eq!(
            w.people_notified(Kind::Incident, incident).await?,
            ["Ada", "Ada"]
        );
    }
    Ok(())
}
