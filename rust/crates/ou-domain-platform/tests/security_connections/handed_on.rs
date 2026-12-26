//! An alert is in line for its case, and has added to the risk of who it names, before its event is
//! stored (#18795, #19185): whatever stops a poll, or the taking of what a product sends, its case
//! opens and its risk counts, each once. The same goes for the email about a ban of one of the project's
//! own addresses.

use crate::common::mailbox::Mailbox;
use crate::common::stored_jobs::stop_as_it_opens_cases;
use crate::pushed::{alert, alerts, connect_crowdsec, connections, normalized};
use crate::support::{falcon, falcon_alert, minutes_ago, server, text, Server, TestResult};
use crate::waiting::{a_minute_later, connect, opened, poll, poll_of, polled, waiting};
use ou_domain_platform::security_entity_risk::recorder::EntityRisk;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::iso;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const OWN_ADDRESS: &str = "203.0.113.10";
const OWN_ADDRESS_IS_BANNED: &str = "CrowdSec banned your own address 203.0.113.10";
const NOT_IN_LINE: &str = "could not be put in line for their security cases";
pub(super) const EVERY_EVENT: &str = "eventUid != ''";

/// A Falcon that was polled up to half an hour ago: the connection, and where its next poll
/// starts.
pub(super) async fn connect_polled(server: &Server) -> TestResult<(Uuid, String)> {
    let connection = connect(server).await?;
    let cursor = iso(minutes_ago(30));
    server
        .change(connection, &format!(r#""cursor" = '{cursor}'"#))
        .await?;
    Ok((connection, cursor))
}

/// From now on PostgreSQL puts nothing in line.
async fn close_line(server: &Server) -> TestResult {
    let sql = r#"ALTER TABLE "ou_threats_waiting" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#;
    server.rows(sql).await?;
    Ok(())
}

async fn open_line(server: &Server) -> TestResult {
    let sql = r#"ALTER TABLE "ou_threats_waiting" DROP CONSTRAINT "closed""#;
    server.rows(sql).await?;
    Ok(())
}

/// From now on ClickHouse stores no batch with one of the `refused` events.
pub(super) async fn refuse_events(server: &Server, refused: &str) -> TestResult {
    let events = format!("{}.SecurityEventItemV1Local", server.clickhouse.database());
    let sql = format!("ALTER TABLE {events} ADD CONSTRAINT refused CHECK NOT ({refused})");
    server.clickhouse.execute_on_server(&sql).await?;
    Ok(())
}

pub(super) async fn take_events(server: &Server) -> TestResult {
    let events = format!("{}.SecurityEventItemV1Local", server.clickhouse.database());
    let sql = format!("ALTER TABLE {events} DROP CONSTRAINT refused");
    server.clickhouse.execute_on_server(&sql).await?;
    Ok(())
}

/// Of each case, how often its detections fired.
async fn fired(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(
            r#"SELECT to_jsonb(SUM("fireCount")) FROM "SecurityDetection"
               WHERE "securityCaseId" IS NOT NULL GROUP BY "securityCaseId""#,
        )
        .await
}

/// Who has risk: their score, and how often each source of it fired.
async fn risks(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(
            r#"SELECT jsonb_build_array("entityValue", "riskScore",
                      jsonb_path_query_array("contributions", '$[*].hits'))
               FROM "SecurityEntityRisk" ORDER BY "entityValue""#,
        )
        .await
}

/// From now on the risk of one High alert opens a case.
async fn open_cases_from_risk(server: &Server) -> TestResult {
    let sql = r#"UPDATE "Project" SET "enableSecurityRiskCases" = true,
                 "securityRiskCaseThreshold" = 50"#;
    server.rows(sql).await?;
    Ok(())
}

/// Each case: its title, and where its detections come from.
async fn cases(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(
            r#"SELECT jsonb_build_array(c."title", jsonb_agg(d."source" ORDER BY d."source"))
               FROM "SecurityCase" c
               JOIN "SecurityDetection" d ON d."securityCaseId" = c."_id"
               GROUP BY c."_id" ORDER BY c."title""#,
        )
        .await
}

// ---------- a poll ----------

#[tokio::test]
async fn a_poll_that_cannot_put_its_alert_in_line_fails_and_the_next_opens_its_case() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let (connection, cursor) = connect_polled(&server).await?;
    let alerts = vec![falcon_alert("c:ind:1", "high", "db-01", minutes_ago(20))];

    close_line(&server).await?;
    let run = polled(&server, connection, alerts.clone()).await?;
    assert_eq!(text(&run, "status"), "failed", "{run}");
    let row = server.connection(connection).await?;
    assert!(text(&row, "lastError").contains(NOT_IN_LINE), "{row}");
    assert_eq!(text(&row, "cursor"), cursor);
    assert!(server.events().await?.is_empty());
    assert!(fired(&server).await?.is_empty());

    open_line(&server).await?;
    // The poll after it finds the alert imported.
    for _ in 0..2 {
        poll(&server, connection, alerts.clone()).await?;
        assert_eq!(server.events().await?.len(), 1);
        assert_eq!(fired(&server).await?, [json!(1)]);
    }
    Ok(())
}

/// A poll stores a thousand events at a time.
#[tokio::test]
async fn a_poll_that_cannot_store_its_second_thousand_opens_the_case_of_each_alert_once(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let (connection, cursor) = connect_polled(&server).await?;
    let created = minutes_ago(20);
    let mut alerts = vec![falcon_alert("c:ind:0", "critical", "db-01", created)];
    alerts.extend(
        (1..1000).map(|nth| falcon_alert(&format!("c:ind:{nth}"), "low", "web-01", created)),
    );
    alerts.push(falcon_alert("c:ind:last", "high", "db-02", created));

    refuse_events(&server, "endsWith(eventUid, ':last')").await?;
    let run = polled(&server, connection, alerts.clone()).await?;
    assert_eq!(text(&run, "status"), "failed", "{run}");
    let row = server.connection(connection).await?;
    assert!(
        text(&row, "lastError").contains("The security events could not be stored"),
        "{row}"
    );
    assert_eq!(text(&row, "cursor"), cursor);
    assert_eq!(server.events().await?.len(), 1000);
    // The one that is stored will be brought by no poll again.
    assert_eq!(a_minute_later(&server).await?, opened(2, 1));
    assert_eq!(fired(&server).await?, [json!(1), json!(1)]);

    // The other one is, and a person is done with its case by then.
    let closed = Uuid::new_v4();
    for sql in [
        format!(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color",
                   "order", "isClosedStatus", "version")
               VALUES ('{closed}', '{}', 'Closed', 'closed', '#16a34a', 2, true, 1)"#,
            server.project
        ),
        format!(
            r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = '{closed}', "closedAt" = now()
               WHERE "_id" IN (SELECT "securityCaseId" FROM "SecurityDetection"
                               WHERE "groupValue" = 'db-02')"#
        ),
    ] {
        server.rows(&sql).await?;
    }
    take_events(&server).await?;
    poll(&server, connection, alerts).await?;
    let row = server.connection(connection).await?;
    assert_eq!(row["lastPollResult"]["ingestedCount"], json!(1), "{row}");
    assert_eq!(server.events().await?.len(), 1001);
    assert_eq!(fired(&server).await?, [json!(1), json!(1)]);
    assert!(waiting(&server).await?.is_empty());
    Ok(())
}

/// Some products give their alerts ids of hundreds of characters.
#[tokio::test]
async fn an_alert_whose_event_is_refused_opens_its_case_once_however_long_its_id_is() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let (connection, _) = connect_polled(&server).await?;
    let long = format!("c:ind:{}", "7".repeat(300));
    let alerts = vec![
        falcon_alert("c:ind:1", "high", "db-01", minutes_ago(20)),
        falcon_alert(&long, "high", "db-02", minutes_ago(20)),
    ];
    refuse_events(&server, EVERY_EVENT).await?;
    let run = polled(&server, connection, alerts.clone()).await?;
    assert_eq!(text(&run, "status"), "failed", "{run}");
    assert_eq!(a_minute_later(&server).await?, opened(2, 1));

    take_events(&server).await?;
    poll(&server, connection, alerts).await?;
    assert_eq!(server.events().await?.len(), 2);
    assert_eq!(fired(&server).await?, [json!(1), json!(1)]);
    // Each was read twice.
    assert_eq!(
        risks(&server).await?,
        [
            json!(["alice", 50, [2]]),
            json!(["db-01", 50, [1]]),
            json!(["db-02", 50, [1]]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn an_alert_opens_its_case_after_the_server_stopped_in_the_middle_of_its_poll() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let (connection, _) = connect_polled(&server).await?;
    open_cases_from_risk(&server).await?;
    let api = falcon(vec![falcon_alert(
        "c:ind:1",
        "high",
        "db-01",
        minutes_ago(20),
    )]);
    let connections = server.connections(&api);
    let run = connections.enqueue(poll_of(&server, connection)).await?;
    stop_as_it_opens_cases(&server.pool, server.project, async move {
        connections.execute_run(run).await
    })
    .await?;
    // Stored, so no poll brings it again.
    assert_eq!(server.events().await?.len(), 1);
    assert!(fired(&server).await?.is_empty());
    assert_eq!(a_minute_later(&server).await?, opened(1, 1));
    assert_eq!(a_minute_later(&server).await?, opened(0, 0));
    assert_eq!(fired(&server).await?, [json!(1)]);
    // Its risk is there too, and raises its cases with the next refresh.
    assert_eq!(
        risks(&server).await?,
        [json!(["alice", 50, [1]]), json!(["db-01", 50, [1]])]
    );
    EntityRisk::new(server.deps.clone()).refresh_due().await;
    assert_eq!(cases(&server).await?, cases_of_an_alert_and_its_risk());
    Ok(())
}

/// What a High alert about alice on db-01 opens: its own case, about db-01, which the risk of db-01
/// joins, and one about alice from her risk.
fn cases_of_an_alert_and_its_risk() -> [Value; 2] {
    [
        json!([
            "Credential dumping — db-01",
            ["Connected Product", "Entity Risk"]
        ]),
        json!(["High risk — alice", ["Entity Risk"]]),
    ]
}

#[tokio::test]
async fn an_alert_opens_the_case_that_the_risk_it_adds_joins() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let (connection, _) = connect_polled(&server).await?;
    open_cases_from_risk(&server).await?;
    let alerts = vec![falcon_alert("c:ind:1", "high", "db-01", minutes_ago(20))];
    poll(&server, connection, alerts).await?;
    assert_eq!(cases(&server).await?, cases_of_an_alert_and_its_risk());
    Ok(())
}

// ---------- what a product sends ----------

#[tokio::test]
async fn an_alert_that_could_not_be_taken_opens_its_case_once_it_is_sent_again() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let runs = connections(&server);
    let sent = normalized(&alerts()[..1]);
    let receive = || runs.receive_pushed_alerts(server.project, connection, sent.clone());

    close_line(&server).await?;
    let why = receive().await.err().unwrap_or_default();
    assert!(why.contains(NOT_IN_LINE), "{why}");
    open_line(&server).await?;
    refuse_events(&server, EVERY_EVENT).await?;
    let why = receive().await.err().unwrap_or_default();
    assert!(why.contains("could not be stored"), "{why}");
    take_events(&server).await?;
    assert!(server.events().await?.is_empty());

    for stored in [1, 0] {
        assert_eq!(receive().await?.rows.len(), stored);
        assert_eq!(server.events().await?.len(), 1);
        assert_eq!(fired(&server).await?, [json!(1)]);
        assert_eq!(risks(&server).await?, risk_of_the_brute_force());
    }
    assert_eq!(a_minute_later(&server).await?, opened(0, 0));
    Ok(())
}

/// What the first of [`alerts`] adds, a brute force of root on bastion-01.
fn risk_of_the_brute_force() -> [Value; 2] {
    [json!(["bastion-01", 25, [1]]), json!(["root", 25, [1]])]
}

#[tokio::test]
async fn an_alert_a_product_sent_opens_its_case_after_the_server_stopped_before_it_answered(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_crowdsec(&server).await?;
    let (runs, project) = (connections(&server), server.project);
    let sent = normalized(&alerts()[..1]);
    let first = sent.clone();
    stop_as_it_opens_cases(&server.pool, project, async move {
        runs.receive_pushed_alerts(project, connection, first).await
    })
    .await?;
    // Sent again, it is one that is there.
    let again = connections(&server)
        .receive_pushed_alerts(project, connection, sent)
        .await?;
    assert_eq!((again.rows.len(), again.duplicates), (0, 1));
    assert_eq!(a_minute_later(&server).await?, opened(1, 1));
    assert_eq!(fired(&server).await?, [json!(1)]);
    assert_eq!(risks(&server).await?, risk_of_the_brute_force());
    Ok(())
}

// ---------- a ban of one of the project's own addresses ----------

/// A CrowdSec whose Open Cases From is off, in a project that protects [`OWN_ADDRESS`].
async fn connect_where_an_address_is_protected(server: &Server) -> TestResult<Uuid> {
    let connection = connect_crowdsec(server).await?;
    server
        .change(connection, r#""caseMinimumSeverity" = NULL"#)
        .await?;
    let sql = format!(
        r#"INSERT INTO "SecurityProtectedEntity" ("projectId", "entityType", "value", "version")
           VALUES ('{}', 'IP Address', '{OWN_ADDRESS}', 1)"#,
        server.project
    );
    server.rows(&sql).await?;
    Ok(connection)
}

fn a_ban_of_the_own_address() -> Vec<NormalizedEvent> {
    normalized(&[alert(
        "crowdsecurity/http-probing",
        OWN_ADDRESS,
        "11111111-1111-4111-8111-111111111101",
        json!({}),
    )])
}

#[tokio::test]
async fn alerts_are_not_taken_while_nobody_can_tell_whether_they_ban_an_own_address() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect_where_an_address_is_protected(&server).await?;
    let runs = connections(&server);
    let receive =
        || runs.receive_pushed_alerts(server.project, connection, a_ban_of_the_own_address());
    server
        .rows(r#"ALTER TABLE "NetworkAddressName" RENAME TO "NetworkAddressNameAway""#)
        .await?;
    let why = receive().await.err().unwrap_or_default();
    assert!(why.contains("own addresses could not be read"), "{why}");
    assert!(server.events().await?.is_empty());

    server
        .rows(r#"ALTER TABLE "NetworkAddressNameAway" RENAME TO "NetworkAddressName""#)
        .await?;
    assert_eq!(receive().await?.own_address_bans, 1);
    assert_eq!(
        server
            .rows(r#"SELECT to_jsonb("title") FROM "SecurityCase""#)
            .await?,
        [json!(OWN_ADDRESS_IS_BANNED)]
    );
    Ok(())
}

/// A Security Admin of the project.
async fn add_security_admin(server: &Server) -> TestResult {
    let (project, team, user) = (server.project, Uuid::new_v4(), Uuid::new_v4());
    for sql in [
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Security', 'security')"#
        ),
        format!(
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission",
                   "scope", "isBlockPermission")
               VALUES (1, '{project}', '{team}', 'SecurityAdmin', 'All', false)"#
        ),
        format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ('{user}', 1, 'Maya', 'maya@example.com', 'maya', true)"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{user}', true)"#
        ),
    ] {
        server.rows(&sql).await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_owners_hear_of_a_ban_of_their_own_address_whichever_run_opens_its_case() -> TestResult
{
    let mut server = ou_testkit::or_skip!(server().await?);
    let mailbox = Arc::new(Mailbox::default());
    let mail = mailbox.mail_service(Arc::clone(&server.deps.service));
    server.deps = server.deps.clone().with_mail_service(mail);
    add_security_admin(&server).await?;
    let connection = connect_where_an_address_is_protected(&server).await?;
    let runs = connections(&server);
    let receive =
        || runs.receive_pushed_alerts(server.project, connection, a_ban_of_the_own_address());
    let told = || -> Vec<String> {
        let mails = mailbox.take().into_iter();
        mails.map(|mail| mail.subject).collect()
    };

    // Its event is refused: the minute's job opens the case.
    refuse_events(&server, EVERY_EVENT).await?;
    assert!(receive().await.is_err());
    assert!(told().is_empty());
    server
        .rows(r#"CREATE TABLE "in_line" AS SELECT * FROM "ou_threats_waiting""#)
        .await?;
    assert_eq!(a_minute_later(&server).await?, opened(1, 1));
    assert_eq!(told(), [OWN_ADDRESS_IS_BANNED]);

    // Sent again and stored, it is the same ban.
    take_events(&server).await?;
    assert_eq!(receive().await?.own_address_bans, 1);
    assert!(told().is_empty());

    // A run that opened the case and stopped before it told anybody leaves the ban in line, which
    // the next cannot record at first.
    server
        .rows(
            r#"INSERT INTO "ou_threats_waiting"
                   ("source_id", "project_id", "fingerprint", "severity", "signal", "taken_at")
               SELECT "source_id", "project_id", "fingerprint", "severity", "signal",
                      now() - INTERVAL '6 minutes'
               FROM "in_line""#,
        )
        .await?;
    server
        .rows(r#"ALTER TABLE "SecurityCase" RENAME TO "SecurityCaseAway""#)
        .await?;
    assert_eq!(a_minute_later(&server).await?, opened(0, 1));
    assert!(told().is_empty());
    server
        .rows(r#"ALTER TABLE "SecurityCaseAway" RENAME TO "SecurityCase""#)
        .await?;
    assert_eq!(a_minute_later(&server).await?, opened(0, 1));
    assert_eq!(told(), [OWN_ADDRESS_IS_BANNED]);
    assert!(waiting(&server).await?.is_empty());
    assert_eq!(fired(&server).await?, [json!(1)]);
    Ok(())
}
