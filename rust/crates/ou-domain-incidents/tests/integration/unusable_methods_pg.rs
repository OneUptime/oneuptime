//! Pages whose rules name a method that no page can go to (#17996): an address, a number or an
//! account that is not verified, a phone or a browser that no longer receives notifications, a
//! custom channel that is turned off. The log has a line for each. When nothing else is left of
//! the rules, the page goes to the person's other methods, and the log and the emails name the
//! method and what to do.

use crate::failed_starts_pg::open;
use crate::on_call_world::{
    run_sql, without_links, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, FAY,
    PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_cache::CacheBackend;
use ou_domain_incidents::on_their_way;
use ou_notifications::rules::{OnCallRuleClaimInFlight, OnCallRuleClaimStore};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// A kind of method: the name of its channel, the column by which a rule names it, its table with
/// the columns it has of its own, what stands in them, and what the log says of a page by it.
type Unusable = [&'static str; 5];

const SMS: Unusable = [
    "SMS",
    "userSmsId",
    r#""UserSMS" ("phone", "verificationCode""#,
    "'+15555550101', '123456'",
    "SMS not sent because phone +15555550101 is not verified.",
];
const PHONE: Unusable = [
    "Push",
    "userPushId",
    r#""UserPush" ("deviceToken", "deviceType", "deviceName""#,
    "'an-old-token', 'iOS', 'Old <phone>'",
    "Push notification not sent: this device no longer receives push notifications. Open the mobile app on it to register it again.",
];
const BROWSER: Unusable = [
    "Push",
    "userPushId",
    r#""UserPush" ("deviceToken", "deviceType", "deviceName""#,
    "'an-old-subscription', 'web', 'Laptop'",
    "Push notification not sent: this browser no longer receives push notifications. Register it again from User Settings > Notification Methods > Push in that browser.",
];
const OF_EACH_KIND: [Unusable; 10] = [
    [
        "Email",
        "userEmailId",
        r#""UserEmail" ("email", "verificationCode""#,
        "'new@example.org', '123456'",
        "Email notification not sent because email new@example.org is not verified.",
    ],
    SMS,
    [
        "Call",
        "userCallId",
        r#""UserCall" ("phone", "verificationCode""#,
        "'+15555550102', '123456'",
        "Call not sent because phone +15555550102 is not verified.",
    ],
    [
        "WhatsApp",
        "userWhatsAppId",
        r#""UserWhatsApp" ("phone", "verificationCode""#,
        "'+15555550103', '123456'",
        "WhatsApp message not sent because phone +15555550103 is not verified.",
    ],
    [
        "Telegram",
        "userTelegramId",
        r#""UserTelegram" ("telegramUserHandle", "verificationCode""#,
        "'ada', '123456'",
        "Telegram message not sent because the Telegram account is not verified.",
    ],
    [
        "Slack",
        "userSlackId",
        r#""UserSlack" ("slackUserName""#,
        "'ada'",
        "Slack message not sent because the Slack account is not verified.",
    ],
    [
        "Microsoft Teams",
        "userMicrosoftTeamsId",
        r#""UserMicrosoftTeams" ("microsoftTeamsUserName""#,
        "'ada'",
        "Microsoft Teams message not sent because the Microsoft Teams account is not verified.",
    ],
    [
        "Mattermost",
        "userMattermostId",
        r#""UserMattermost" ("mattermostUserName""#,
        "'ada'",
        "Mattermost message not sent because the Mattermost account is not verified.",
    ],
    PHONE,
    BROWSER,
];

/// A custom channel that is turned off.
const OLD_PAGER: Uuid = Uuid::from_u128(0x1799_6000_0000_4000_8000_0000_0000_0001);
const OLD_PAGER_LINE: &str = "Not sent: Old pager is turned off.";

const TO_DO: &str =
    " Ask them to verify it, or to register it again, in User Settings > Notification Methods.";

/// Forgets every rule of `person`.
async fn without_rules(w: &OnCallWorld, person: Uuid) -> TestResult {
    let sql = format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{person}'"#);
    run_sql(&w.pool, sql).await
}

/// Gives `person` a method that no page can go to, and the rule `id` that names it for critical
/// incidents, `minutes` after the page.
async fn rule_by(
    w: &OnCallWorld,
    person: Uuid,
    [_, column, table, values, _]: Unusable,
    (id, minutes): (Uuid, i32),
) -> TestResult {
    let severity = Kind::Incident.severity(Severity::Critical);
    run_sql(
        &w.pool,
        format!(
            r#"WITH "method" AS (
                   INSERT INTO {table}, "version", "projectId", "userId", "isVerified")
                   VALUES ({values}, 1, '{PROJECT}', '{person}', false) RETURNING "_id"
               )
               INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
                   "ruleType", "incidentSeverityId", "notifyAfterMinutes", "isOptOut", "{column}")
               SELECT '{id}', 1, '{PROJECT}', '{person}', 'When incident on-call policy is executed',
                   '{severity}', {minutes}, false, "_id" FROM "method""#
        ),
    )
    .await
}

/// Has a rule of `person` for critical incidents name the custom channel.
async fn rule_by_the_old_pager(w: &OnCallWorld, person: Uuid, id: Uuid) -> TestResult {
    let severity = Kind::Incident.severity(Severity::Critical);
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "secret", "isEnabled")
               VALUES ('{OLD_PAGER}', 1, 'Old pager', 'secret', false);
               INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
                   "ruleType", "incidentSeverityId", "notifyAfterMinutes", "isOptOut",
                   "customNotificationChannelId")
               VALUES ('{id}', 1, '{PROJECT}', '{person}', 'When incident on-call policy is executed',
                   '{severity}', 0, false, '{OLD_PAGER}')"#
        ),
    )
    .await
}

/// Opens a critical incident that names `policy`, and waits until its pages and the emails about
/// them went out.
async fn paged(w: &OnCallWorld, policy: Uuid) -> TestResult<Uuid> {
    let incident = open(w, Kind::Incident, policy).await?;
    w.levels_paged().await?;
    w.settle().await;
    Ok(incident)
}

/// What the log of the last page to `person` says of each method that a rule of theirs names and
/// that it could not go to, the first written first.
async fn not_sent(w: &OnCallWorld, person: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "status" = 'Error' AND "userNotificationRuleId" IS NOT NULL
             AND num_nonnulls("userEmailId", "userSmsId", "userCallId", "userPushId",
                     "userWhatsAppId", "userTelegramId", "userSlackId", "userMicrosoftTeamsId",
                     "userMattermostId", "customNotificationChannelId") = 1
             AND "userNotificationLogId" = (
                 SELECT "_id" FROM "UserOnCallLog" WHERE "userId" = $1
                 ORDER BY "createdAt" DESC LIMIT 1)
           ORDER BY "createdAt""#,
    )
    .bind(person)
    .fetch_all(&w.pool)
    .await?)
}

/// What the run says of its page to `person`, for the last one.
async fn line_of(w: &OnCallWorld, person: Uuid) -> TestResult<[String; 2]> {
    let (status, message): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "alertSentToUserId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(person)
    .fetch_one(&w.pool)
    .await?;
    Ok([status, message])
}

/// Each method of a rule that cannot be used has its line, for a real page and for a test page,
/// and the page goes to the address that Ada verified.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_method_that_cannot_be_used_is_logged() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    without_rules(&w, ADA).await?;
    // Of rules that go out at the same time, the one with the lowest id comes first.
    let mut ids = (1..).map(Uuid::from_u128);
    let mut id = || ids.next().unwrap_or_default();
    for method in OF_EACH_KIND {
        rule_by(&w, ADA, method, (id(), 0)).await?;
    }
    rule_by_the_old_pager(&w, ADA, id()).await?;
    let mut said = OF_EACH_KIND.map(|[.., line]| line).to_vec();
    said.push(OLD_PAGER_LINE);
    let of_the_run = [
        "Notification Sent".to_string(),
        format!("Every notification rule for Critical names a method that cannot be used (Email, SMS, Call, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost, Push, Custom Channel); notified via fallback (Email).{TO_DO}"),
    ];

    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let incident = paged(&w, policy).await?;
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    assert_eq!(not_sent(&w, ADA).await?, said);
    assert_eq!(line_of(&w, ADA).await?, of_the_run);

    let before = w.mail.people().len();
    let (code, answer) = w
        .send(
            ADA,
            Method::POST,
            "/on-call-test-page/page-person",
            Some(&json!({
                "recordKind": "Incident",
                "severityId": Kind::Incident.severity(Severity::Critical),
            })),
        )
        .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    on_their_way::finish().await;
    assert_eq!(w.mail.people()[before..], ["ada"]);
    assert_eq!(not_sent(&w, ADA).await?, said);
    assert_eq!(line_of(&w, ADA).await?, of_the_run);
    Ok(())
}

/// The log, the feed and both emails say of people whose only rule names such a method which one
/// it is and what to do, not that they have no rule. An owner reads no number.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_can_change_it_reads_which_method_it_is_and_what_to_do() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let people = [BOB, CAT, DAN, FAY];
    for person in people {
        without_rules(&w, person).await?;
    }
    rule_by_the_old_pager(&w, BOB, Uuid::new_v4()).await?;
    rule_by(&w, CAT, SMS, (Uuid::new_v4(), 0)).await?;
    // A rule that would come later, if it could be sent.
    rule_by(&w, DAN, PHONE, (Uuid::new_v4(), 10)).await?;
    rule_by(&w, FAY, BROWSER, (Uuid::new_v4(), 0)).await?;
    let policy = w.policy("Payments", &[(&people, 30)]).await?;
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "OnCallDutyPolicyOwnerUser" ("version", "projectId", "onCallDutyPolicyId", "userId")
               VALUES (1, '{PROJECT}', '{policy}', '{ADA}');
               UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{FAY}'"#
        ),
    )
    .await?;

    let incident = paged(&w, policy).await?;
    let mut notified = w.people_notified(Kind::Incident, incident).await?;
    notified.sort();
    assert_eq!(notified, ["Bob", "Cat", "Dan"]);
    let by_email = "; notified via fallback (Email).";
    let nowhere = ", and Fay Wray has no verified notification method on a channel that is on, so this page could not be delivered.";
    let an_admin = " A server admin can set it right in the Admin Dashboard, under Settings > Notifications > Custom Channels.";
    for (person, status, channel, became, to_do, line) in [
        (
            BOB,
            "Notification Sent",
            "Custom Channel",
            by_email,
            an_admin,
            OLD_PAGER_LINE,
        ),
        (CAT, "Notification Sent", "SMS", by_email, TO_DO, SMS[4]),
        (DAN, "Notification Sent", "Push", by_email, TO_DO, PHONE[4]),
        (FAY, "Error", "Push", nowhere, TO_DO, BROWSER[4]),
    ] {
        let says = format!("Every notification rule for Critical names a method that cannot be used ({channel}){became}{to_do}");
        assert_eq!(line_of(&w, person).await?, [status, &says]);
        assert_eq!(not_sent(&w, person).await?, [line]);
        let feed = w.feed(Kind::Incident, incident).await?;
        let times = feed.iter().filter(|entry| entry.ends_with(&says)).count();
        assert_eq!(times, 1, "{says}\n{feed:#?}");
    }

    let pager = "The custom channel &quot;Old pager&quot; is turned off: a server admin can turn it on in the Admin Dashboard, under Settings &gt; Notifications &gt; Custom Channels.";
    let to_do = "Have that set right, or ask them to add a rule for Critical incident with another method in User Settings &gt; How to Reach Me, or remove them from the escalation level if they are not meant to be paged for it.";
    let used = "On-call fallback used in Acme";
    let instead = "You were paged in Acme on another method than your rules name";
    for (reader, subject, about, said) in [
        ("ada", used, "Bob Kahn", &["has notification rules for it only with a method that cannot be used (Custom Channel).", pager, to_do][..]),
        ("ada", used, "Cat Stevens", &["(SMS).", "Their phone number is not verified for SMS: they can verify it in User Settings &gt; Notification Methods."][..]),
        ("ada", used, "Dan Rather", &["(Push).", "Their phone &quot;Old &lt;phone&gt;&quot; no longer receives push notifications: they can open the mobile app on it to register it again."][..]),
        (
            "ada",
            "A page in Acme reached nobody",
            "Fay Wray",
            &[
                "They have notification rules for it only with a method that cannot be used (Push), and no verified notification method on a channel that is on, so this page reached them on no channel at all.",
                "Their browser &quot;Laptop&quot; no longer receives push notifications: they can register it again in that browser, in User Settings &gt; Notification Methods &gt; Push.",
                to_do,
            ][..],
        ),
        ("bob", instead, "", &["but you have notification rules for it only with a method that cannot be used (Custom Channel). We reached you on your verified Email instead.", pager][..]),
        ("cat", instead, "", &["Your phone number +15555550101 is not verified for SMS: you can verify it in User Settings &gt; Notification Methods."][..]),
        (
            "dan",
            instead,
            "",
            &[
                "Your phone &quot;Old &lt;phone&gt;&quot; no longer receives push notifications: you can open the mobile app on it to register it again.",
                "Set that right, or add a rule with another method, so future pages arrive the way you want them to: ",
            ][..],
        ),
        (
            "fay",
            "A page in Acme could not reach you",
            "",
            &[
                "You have notification rules for it only with a method that cannot be used (Push), and no verified notification method on a channel that is on, so nothing was sent anywhere.",
                "Your browser &quot;Laptop&quot; no longer receives push notifications: you can register it again in that browser, in User Settings &gt; Notification Methods &gt; Push.",
                "Until that is set right, or you add another verified notification method, every page like it that is routed to you is lost: ",
            ][..],
        ),
    ] {
        let to = format!("{reader}@example.com");
        let letters = w.mail.letters();
        let html = letters
            .iter()
            .find(|mail| mail.to == to && mail.subject == subject && mail.html.contains(about))
            .map_or("", |mail| mail.html.as_str());
        for sentence in said {
            assert!(html.contains(sentence), "{reader}: {about}: {sentence}\n{html}");
        }
        assert!(reader != "ada" || !html.contains("+1555"), "{html}");
        assert!(!html.contains("no notification rule"), "{html}");
    }

    // The project pages people by their own rules alone.
    let sql = r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = true"#;
    run_sql(&w.pool, sql.to_string()).await?;
    let incident = paged(&w, policy).await?;
    let nobody: [&str; 0] = [];
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, nobody);
    let says = format!("Every notification rule for Critical names a method that cannot be used (Push), and this project does not fall back on people's verified methods, so this page was not delivered.{TO_DO}");
    assert_eq!(line_of(&w, DAN).await?, ["Error", &says]);
    assert_eq!(not_sent(&w, DAN).await?, [PHONE[4]]);
    Ok(())
}

/// Beside a rule that sends the page, one whose method cannot be used is logged when the page
/// starts, and one that comes later with the job that sends what is due, unless nothing else is
/// left to be sent. Nothing falls back, and no page waits for a rule that can send nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn beside_a_rule_that_sends_the_others_are_logged() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    rule_by(&w, ADA, SMS, (Uuid::new_v4(), 0)).await?;
    rule_by(&w, ADA, PHONE, (Uuid::new_v4(), 10)).await?;
    without_rules(&w, BOB).await?;
    w.notify(BOB, 10).await?;
    rule_by(&w, BOB, PHONE, (Uuid::new_v4(), 10)).await?;
    let policy = w.policy("Payments", &[(&[ADA, BOB], 60)]).await?;
    let incident = paged(&w, policy).await?;

    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    let sent = ["Notification Sent", "Alert Sent"];
    assert_eq!(line_of(&w, ADA).await?, sent);
    assert_eq!(not_sent(&w, ADA).await?, [SMS[4], PHONE[4]]);
    assert!(not_sent(&w, BOB).await?.is_empty());
    let of_each = |pages: Vec<crate::on_call_world::Page>| {
        let pages = pages.into_iter();
        pages.map(|page| page.status).collect::<Vec<_>>()
    };
    let pages = w.pages(Kind::Incident, incident).await?;
    assert_eq!(of_each(pages), ["Completed", "Executing"]);
    let feed = w.feed(Kind::Incident, incident).await?;
    let could_not = |person: &str, via: &str| {
        let says = format!("On-call policy **Payments** could not page **{person}** via {via} at **Level 1 of 1**.");
        feed.iter().any(|entry| without_links(entry) == says)
    };
    assert!(could_not("Ada Lovelace", "SMS"), "{feed:#?}");
    assert!(could_not("Ada Lovelace", "push notification"), "{feed:#?}");

    for minutes in [11, 12] {
        w.person_page_job(minutes).await?;
        let notified = w.people_notified(Kind::Incident, incident).await?;
        assert_eq!(notified, ["Ada", "Bob"], "{minutes}");
        assert_eq!(not_sent(&w, BOB).await?, [PHONE[4]], "{minutes}");
        assert_eq!(not_sent(&w, ADA).await?.len(), 2, "{minutes}");
    }
    let pages = w.pages(Kind::Incident, incident).await?;
    assert_eq!(of_each(pages), ["Completed", "Completed"]);
    // Nobody is told by email of a rule beside one that works.
    let letters = w.mail.letters();
    assert!(letters
        .iter()
        .all(|mail| !mail.to.ends_with("@example.com")));
    Ok(())
}

/// The answer to the write of a rule's notifications was lost, with the line for its phone among
/// them. The rule runs again all the same, and the log has each once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_whose_write_had_no_answer_runs_again_beside_such_a_line() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let rule = Uuid::new_v4();
    rule_by(&w, ADA, PHONE, (rule, 10)).await?;
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "UserNotificationRule" SET "userEmailId" = method."_id"
               FROM "UserEmail" method
               WHERE "UserNotificationRule"."_id" = '{rule}' AND method."userId" = '{ADA}'"#
        ),
    )
    .await?;
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    paged(&w, policy).await?;
    w.person_page_job(11).await?;
    assert_eq!(w.mail.people(), ["ada", "ada"]);
    assert_eq!(not_sent(&w, ADA).await?, [PHONE[4]]);

    let (page, claimed_at): (Uuid, String) = sqlx::query_as(
        r#"UPDATE "UserOnCallLog" SET "status" = 'Executing'
           RETURNING "_id", "executedNotificationRules" ->> $1::text"#,
    )
    .bind(rule.to_string())
    .fetch_one(&w.pool)
    .await?;
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "UserOnCallLogTimeline" SET "status" = 'Sending', "version" = 1
               WHERE "userNotificationRuleId" = '{rule}' AND "userEmailId" IS NOT NULL"#
        ),
    )
    .await?;
    OnCallRuleClaimStore::new(Some(Arc::clone(&w.cache) as Arc<dyn CacheBackend>))
        .keep_in_flight(
            &page.to_string(),
            OnCallRuleClaimInFlight {
                claim_key: rule.to_string(),
                rule_id: rule.to_string(),
                claimed_at_ms: chrono::DateTime::parse_from_rfc3339(&claimed_at)?
                    .timestamp_millis(),
                owed: true,
            },
        )
        .await;
    for minutes in [11, 12] {
        w.person_page_job(minutes).await?;
        assert_eq!(w.mail.people(), ["ada", "ada", "ada"], "{minutes}");
        assert_eq!(not_sent(&w, ADA).await?, [PHONE[4]], "{minutes}");
    }
    Ok(())
}
